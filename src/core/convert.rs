//! Konversi PDF ke DOCX.
//!
//! 1. Pdfium: ambil setiap karakter (posisi, font, ukuran, tebal/miring, warna), path (garis
//!    tabel, bidang warna, grafik vektor), dan gambar.
//! 2. `layout`: susun menjadi paragraf, tabel, dan gambar dalam urutan baca.
//! 3. docx-rs: tulis dengan ukuran halaman, margin, font, perataan, indentasi, dan spasi
//!    yang mendekati PDF aslinya. Grafik di-render dari halaman agar tampil persis.

use std::collections::HashMap;
use std::io::Cursor;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use docx_rs::{
    AlignmentType, Docx, LineSpacing, LineSpacingType, PageMargin, Paragraph, Pic, Run, RunFonts, Shading, ShdType,
    SpecialIndentType, Tab, TabValueType, Table, TableCell, TableCellMargins, TableLayoutType, TableRow, VMergeType,
    WidthType,
};
use pdfium_render::prelude::*;

use super::layout::{self, Align, Block, DocOut, Glyph, PageIn, PageOut, PathInfo, Rect, Style, VMerge};
use super::{open_pdf, output, pdf_err, ranges, Reporter};
use crate::error::AppError;

const EMU_PER_PT: f32 = 12_700.0;

/// Mengubah PDF (semua halaman, atau rentang tertentu) menjadi satu file DOCX di `output`.
pub fn pdf_to_docx(
    pdfium: &Pdfium,
    input: &Path,
    pages: Option<&[RangeInclusive<usize>]>,
    output: &Path,
    rep: &mut Reporter,
) -> Result<PathBuf, AppError> {
    let doc = open_pdf(pdfium, input)?;
    let page_count = doc.pages().len() as usize;
    let list: Vec<usize> = match pages {
        Some(r) => ranges::page_list(r).into_iter().filter(|p| *p >= 1 && *p <= page_count).collect(),
        None => (1..=page_count).collect(),
    };
    if list.is_empty() {
        return Err(AppError::BadRange("tidak ada halaman yang dipilih".into()));
    }
    let total = list.len() * 2 + 1;

    // 1. Ekstraksi
    let mut styles = StyleTable::default();
    let mut inputs = Vec::with_capacity(list.len());
    for (k, number) in list.iter().enumerate() {
        let page = doc.pages().get((number - 1) as PdfPageIndex).map_err(pdf_err)?;
        inputs.push(extract_page(&page, &mut styles));
        rep.step(k + 1, total)?;
    }
    if inputs.iter().all(|p| p.glyphs.is_empty()) {
        return Err(AppError::NoText(input.to_path_buf()));
    }

    // 2. Tata letak
    let laid = layout::layout_document(&inputs);
    drop(inputs);

    // 3. Gambar: render bagian halaman yang berisi grafik.
    let mut pictures: Vec<HashMap<usize, (Vec<u8>, u32, u32)>> = Vec::with_capacity(laid.pages.len());
    for (k, (number, page_out)) in list.iter().zip(&laid.pages).enumerate() {
        let mut figs = Vec::new();
        collect_figures(&page_out.blocks, &mut figs);
        let mut map = HashMap::new();
        if !figs.is_empty() {
            let page = doc.pages().get((number - 1) as PdfPageIndex).map_err(pdf_err)?;
            map = render_figures(&page, &figs);
        }
        pictures.push(map);
        rep.step(list.len() + k + 1, total)?;
    }

    // 4. Tulis DOCX
    let docx = write_docx(&laid, &styles, &pictures);
    rep.check()?;
    let tmp = output::temp_for(output);
    let write = || -> Result<(), AppError> {
        let file = std::fs::File::create(&tmp)?;
        docx.build()
            .pack(file)
            .map_err(|e| AppError::Pdf(format!("gagal menulis DOCX: {e}")))?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    rep.step(total, total).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    output::commit(&tmp, output)?;
    Ok(output.to_path_buf())
}

// ---------------------------------------------------------------------------
// Ekstraksi
// ---------------------------------------------------------------------------

#[derive(Default)]
struct StyleTable {
    list: Vec<Style>,
    index: HashMap<Style, usize>,
    /// Jumlah karakter per gaya, untuk gaya bawaan dokumen.
    count: Vec<usize>,
}

impl StyleTable {
    fn intern(&mut self, s: Style) -> usize {
        let i = match self.index.get(&s) {
            Some(&i) => i,
            None => {
                self.list.push(s.clone());
                self.count.push(0);
                self.index.insert(s, self.list.len() - 1);
                self.list.len() - 1
            }
        };
        self.count[i] += 1;
        i
    }
}

fn rect_of(r: &PdfRect) -> Rect {
    Rect::new(r.left().value, r.bottom().value, r.right().value, r.top().value)
}

fn extract_page(page: &PdfPage, styles: &mut StyleTable) -> PageIn {
    let w = page.width().value;
    let h = page.height().value;
    let mut out = PageIn { w, h, ..Default::default() };

    // Cache gaya per (nama font, ukuran, bobot, flag, warna) agar tidak memetakan nama font berulang.
    let mut font_cache: HashMap<String, (String, bool, bool)> = HashMap::new();
    if let Ok(text) = page.text() {
        let (mut space, mut brk) = (false, true);
        for ch in text.chars().iter() {
            let Some(mut c) = ch.unicode_char() else { continue };
            if c == '\r' || c == '\n' {
                brk = true;
                continue;
            }
            if c.is_whitespace() {
                space = true;
                continue;
            }
            if (c as u32) < 0x20 && c != '\u{2}' {
                continue;
            }
            if (c as u32) == 0xFFFE || (c as u32) == 0xFFFF {
                continue;
            }
            if let Ok(a) = ch.angle_degrees() {
                let a = a.rem_euclid(360.0);
                if a > 3.0 && a < 357.0 {
                    continue; // teks miring/tegak (mis. tanda air di margin)
                }
            }
            let Ok(loose) = ch.loose_bounds() else { continue };
            let lb = rect_of(&loose);
            let mut size = ch.scaled_font_size().value;
            if size <= 0.5 {
                size = lb.h().max(1.0);
            }
            let base = ch.origin_y().map(|y| y.value).unwrap_or(lb.b + 0.22 * size);
            let rect = Rect::new(lb.l, base - 0.22 * size, lb.r.max(lb.l + 0.05 * size), base + 0.78 * size);

            let raw = ch.font_name();
            let (font, name_bold, name_italic) = font_cache
                .entry(raw.clone())
                .or_insert_with(|| {
                    let lower = raw.to_lowercase();
                    let bold = ["bold", "black", "heavy", "semibold", "demi"].iter().any(|k| lower.contains(k));
                    let italic = lower.contains("italic") || lower.contains("oblique") || lower.ends_with("-it") || lower.contains("-it,");
                    (word_font(&raw, ch.font_is_serif(), ch.font_is_fixed_pitch()), bold, italic)
                })
                .clone();
            let bold = name_bold
                || ch.font_is_bold_reenforced()
                || matches!(
                    ch.font_weight(),
                    Some(PdfFontWeight::Weight600 | PdfFontWeight::Weight700Bold | PdfFontWeight::Weight800 | PdfFontWeight::Weight900)
                )
                || matches!(ch.font_weight(), Some(PdfFontWeight::Custom(w)) if w >= 600);
            let italic = name_italic || ch.font_is_italic();
            // Teks putih dipertahankan di sini; penulis DOCX menghitamkannya bila latarnya tidak ikut.
            let color = ch.fill_color().map(|c| [c.red(), c.green(), c.blue()]).unwrap_or([0, 0, 0]);
            // Font simbol: butir daftar jadi '•' biasa; simbol lain di area pribadi Unicode
            // tetap memakai font aslinya (Word memetakannya), selebihnya ke Segoe UI Symbol.
            let mut font = font;
            let symbolic = font == "Symbol" || font == "Wingdings" || ch.font_is_symbolic();
            if symbolic || ('\u{F000}'..='\u{F0FF}').contains(&c) {
                let pua = ('\u{F000}'..='\u{F0FF}').contains(&c);
                if matches!(c as u32, 0xF0B7 | 0xF0A7 | 0xF06C | 0xF0D8 | 0xF0A8 | 0xF076 | 0xF0FC) || c == '·' || c == '\u{FFFD}' {
                    c = '•';
                    font = "Arial".into();
                } else if !pua && symbolic {
                    font = "Segoe UI Symbol".into();
                }
            }
            let style = styles.intern(Style {
                font,
                half_pts: ((size * 2.0).round() as u32).clamp(2, 3200),
                bold,
                italic,
                color,
            });
            out.glyphs.push(Glyph { c, rect, size, style, bold, space_before: space, break_before: brk });
            space = false;
            brk = false;
        }
    }

    for obj in page.objects().iter() {
        collect_object(&obj, &mut out, None, 0);
    }
    out
}

fn apply(m: &Option<Vec<PdfMatrix>>, x: f32, y: f32) -> (f32, f32) {
    let (mut x, mut y) = (x, y);
    if let Some(ms) = m {
        for mx in ms {
            let (a, b) = mx.apply_to_points(PdfPoints::new(x), PdfPoints::new(y));
            x = a.value;
            y = b.value;
        }
    }
    (x, y)
}

fn transform_rect(r: Rect, m: &Option<Vec<PdfMatrix>>) -> Rect {
    let pts = [apply(m, r.l, r.b), apply(m, r.r, r.b), apply(m, r.l, r.t), apply(m, r.r, r.t)];
    let mut out = Rect::new(pts[0].0, pts[0].1, pts[0].0, pts[0].1);
    for p in &pts[1..] {
        out = out.union(&Rect::new(p.0, p.1, p.0, p.1));
    }
    out
}

/// Mengumpulkan path dan gambar. Objek di dalam Form XObject berkoordinat ruang form,
/// jadi matriks form-form induknya diterapkan (`outer`, dari dalam ke luar).
fn collect_object(obj: &PdfPageObject, out: &mut PageIn, outer: Option<Vec<PdfMatrix>>, depth: usize) {
    let Ok(q) = obj.bounds() else { return };
    let bounds = transform_rect(Rect::new(q.left().value, q.bottom().value, q.right().value, q.top().value), &outer);
    if let Some(img) = obj.as_image_object() {
        let _ = img;
        out.images.push(bounds);
    } else if let Some(path) = obj.as_path_object() {
        let mut info = PathInfo {
            rect: bounds,
            stroked: path.is_stroked().unwrap_or(false),
            filled: path.fill_mode().map(|m| m != PdfPathFillMode::None).unwrap_or(false),
            ..Default::default()
        };
        if info.filled {
            if let Ok(c) = path.fill_color() {
                if c.alpha() < 10 {
                    info.filled = false;
                }
                info.fill = [c.red(), c.green(), c.blue()];
            }
        }
        if info.stroked {
            if let Ok(c) = path.stroke_color() {
                if c.alpha() < 10 {
                    info.stroked = false;
                }
            }
        }
        let own = path.matrix().ok();
        let mut chain = Vec::new();
        if let Some(m) = own {
            chain.push(m);
        }
        if let Some(o) = &outer {
            chain.extend(o.iter().copied());
        }
        let chain = Some(chain);
        let segs = path.segments();
        let n = segs.len();
        if n > 4000 {
            info.curvy = true; // grafik rumit: cukup diperlakukan sebagai gambar
        } else {
            let mut pts: Vec<(f32, f32)> = Vec::new();
            let (mut cur, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
            for s in segs.raw().iter() {
                let p = apply(&chain, s.x().value, s.y().value);
                match s.segment_type() {
                    PdfPathSegmentType::MoveTo => {
                        cur = p;
                        start = p;
                    }
                    PdfPathSegmentType::LineTo => {
                        info.pieces.push([cur.0, cur.1, p.0, p.1]);
                        cur = p;
                    }
                    PdfPathSegmentType::BezierTo => {
                        info.curvy = true;
                        cur = p;
                    }
                    PdfPathSegmentType::Unknown => {}
                }
                pts.push(p);
                if s.is_close() && (cur.0 - start.0).abs() + (cur.1 - start.1).abs() > 0.01 {
                    info.pieces.push([cur.0, cur.1, start.0, start.1]);
                    cur = start;
                }
            }
            if !info.curvy && !pts.is_empty() && pts.len() <= 6 {
                let mut pr = Rect::new(pts[0].0, pts[0].1, pts[0].0, pts[0].1);
                for p in &pts {
                    pr = pr.union(&Rect::new(p.0, p.1, p.0, p.1));
                }
                let on_edge = |p: &(f32, f32)| {
                    ((p.0 - pr.l).abs() < 0.6 || (p.0 - pr.r).abs() < 0.6) && ((p.1 - pr.b).abs() < 0.6 || (p.1 - pr.t).abs() < 0.6)
                };
                info.rect_like = pts.iter().all(on_edge);
                if info.rect_like && info.filled && !info.stroked {
                    info.rect = pr;
                }
            }
        }
        out.paths.push(info);
    } else if let Some(form) = obj.as_x_object_form_object() {
        if depth > 4 {
            return;
        }
        let mut chain = Vec::new();
        if let Ok(m) = form.matrix() {
            chain.push(m);
        }
        if let Some(o) = &outer {
            chain.extend(o.iter().copied());
        }
        for child in form.iter() {
            collect_object(&child, out, Some(chain.clone()), depth + 1);
        }
    }
}

/// Memetakan nama font PDF ke font yang umum tersedia di Windows/Word.
pub fn word_font(raw: &str, serif: bool, fixed: bool) -> String {
    let name = match raw.split_once('+') {
        Some((p, n)) if p.len() == 6 && p.chars().all(|c| c.is_ascii_uppercase()) => n,
        _ => raw,
    };
    let base = name.split(['-', ',']).next().unwrap_or(name);
    let key: String = base.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
    const KNOWN: &[(&str, &str)] = &[
        ("timesnewroman", "Times New Roman"),
        ("times", "Times New Roman"),
        ("arialnarrow", "Arial Narrow"),
        ("arialblack", "Arial Black"),
        ("arialunicode", "Arial"),
        ("arial", "Arial"),
        ("helvetica", "Arial"),
        ("calibri", "Calibri"),
        ("cambria", "Cambria"),
        ("candara", "Candara"),
        ("constantia", "Constantia"),
        ("corbel", "Corbel"),
        ("consolas", "Consolas"),
        ("georgia", "Georgia"),
        ("verdana", "Verdana"),
        ("tahoma", "Tahoma"),
        ("segoeui", "Segoe UI"),
        ("garamond", "Garamond"),
        ("ebgaramond", "Garamond"),
        ("bookantiqua", "Book Antiqua"),
        ("bookmanoldstyle", "Bookman Old Style"),
        ("bookman", "Bookman Old Style"),
        ("palatino", "Palatino Linotype"),
        ("centurygothic", "Century Gothic"),
        ("centuryschoolbook", "Century Schoolbook"),
        ("century", "Century"),
        ("trebuchet", "Trebuchet MS"),
        ("couriernew", "Courier New"),
        ("courier", "Courier New"),
        ("lucidaconsole", "Lucida Console"),
        ("lucidasans", "Lucida Sans"),
        ("franklingothic", "Franklin Gothic Book"),
        ("gillsans", "Gill Sans MT"),
        ("comicsans", "Comic Sans MS"),
        ("impact", "Impact"),
        ("aptos", "Aptos"),
        ("bahnschrift", "Bahnschrift"),
        ("symbol", "Symbol"),
        ("wingdings", "Wingdings"),
        ("nimbusromno", "Times New Roman"),
        ("nimbusroman", "Times New Roman"),
        ("nimbussan", "Arial"),
        ("nimbusmono", "Courier New"),
        ("liberationserif", "Times New Roman"),
        ("liberationsans", "Arial"),
        ("liberationmono", "Courier New"),
        ("dejavuserif", "Cambria"),
        ("dejavusansmono", "Consolas"),
        ("dejavusans", "Verdana"),
        ("cmss", "Arial"),
        ("cmtt", "Courier New"),
        ("cmr", "Times New Roman"),
        ("cmbx", "Times New Roman"),
        ("cmti", "Times New Roman"),
        ("lmroman", "Times New Roman"),
        ("lmsans", "Arial"),
        ("lmmono", "Courier New"),
        ("sourcesans", "Segoe UI"),
        ("sourceserif", "Cambria"),
        ("roboto", "Segoe UI"),
        ("opensans", "Segoe UI"),
        ("montserrat", "Century Gothic"),
        ("lato", "Segoe UI"),
        ("poppins", "Century Gothic"),
        ("myriad", "Segoe UI"),
        ("minion", "Cambria"),
        ("charis", "Cambria"),
        ("gulliver", "Times New Roman"),
        ("stix", "Times New Roman"),
        ("txfonts", "Times New Roman"),
        ("utopia", "Palatino Linotype"),
    ];
    let mut known: Vec<&(&str, &str)> = KNOWN.iter().collect();
    known.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    if let Some((_, f)) = known.iter().find(|(k, _)| key.starts_with(k)) {
        return (*f).to_string();
    }
    if fixed || key.contains("mono") || key.contains("code") {
        "Courier New".into()
    } else if serif || key.contains("serif") && !key.contains("sans") || key.contains("roman") {
        "Times New Roman".into()
    } else {
        "Arial".into()
    }
}

// ---------------------------------------------------------------------------
// Gambar
// ---------------------------------------------------------------------------

fn collect_figures(blocks: &[Block], out: &mut Vec<Rect>) {
    for b in blocks {
        match b {
            Block::Figure(f) => out.push(f.rect),
            Block::Table(t) => {
                for row in &t.rows {
                    for c in row {
                        collect_figures(&c.content, out);
                    }
                }
            }
            Block::Para(_) => {}
        }
    }
}

fn fig_key(r: &Rect) -> usize {
    ((r.l * 7.0) as i64 ^ ((r.t * 13.0) as i64) << 20 ^ ((r.w() * 3.0) as i64) << 40) as usize
}

/// Me-render halaman sekali lalu memotong setiap daerah gambar menjadi PNG.
fn render_figures(page: &PdfPage, figs: &[Rect]) -> HashMap<usize, (Vec<u8>, u32, u32)> {
    let mut out = HashMap::new();
    let (pw, ph) = (page.width().value, page.height().value);
    let biggest = figs.iter().map(|f| f.area()).fold(0.0, f32::max);
    let dpi = if biggest > 0.4 * pw * ph { 150.0 } else { 200.0 };
    let scale = (dpi / 72.0f32).min(3200.0 / pw.max(ph));
    let config = PdfRenderConfig::new().scale_page_by_factor(scale).render_form_data(true);
    let Ok(bitmap) = page.render_with_config(&config) else { return out };
    let img = bitmap.as_image().to_rgb8();
    let (iw, ih) = (img.width(), img.height());
    for f in figs {
        let pad = 1.0;
        let x0 = ((f.l - pad) * scale).floor().clamp(0.0, iw as f32) as u32;
        let x1 = ((f.r + pad) * scale).ceil().clamp(0.0, iw as f32) as u32;
        let y0 = ((ph - f.t - pad) * scale).floor().clamp(0.0, ih as f32) as u32;
        let y1 = ((ph - f.b + pad) * scale).ceil().clamp(0.0, ih as f32) as u32;
        if x1 <= x0 + 1 || y1 <= y0 + 1 {
            continue;
        }
        let crop = image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image();
        let (cw, chh) = (crop.width(), crop.height());
        let mut png = Vec::new();
        if image::DynamicImage::ImageRgb8(crop)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .is_ok()
        {
            out.insert(fig_key(f), (png, cw, chh));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Penulisan DOCX
// ---------------------------------------------------------------------------

fn tw(pt: f32) -> i32 {
    (pt * 20.0).round() as i32
}

/// Menghapus karakter yang tidak sah di XML 1.0 (penyebab file DOCX tidak bisa dibuka).
pub fn xml_safe(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\t' | '\n' | '\r' => Some(c),
            '\u{2}' => Some('-'),
            c if (c as u32) < 0x20 => None,
            '\u{FFFE}' | '\u{FFFF}' => None,
            c => Some(c),
        })
        .collect()
}

struct Writer<'a> {
    styles: &'a StyleTable,
    pictures: &'a HashMap<usize, (Vec<u8>, u32, u32)>,
    /// Lebar area tulis (pt).
    text_w: f32,
    text_h: f32,
}

impl Writer<'_> {
    fn run(&self, text: &str, style: usize, dark_bg: bool) -> Vec<Run> {
        let s = &self.styles.list[style];
        let mut runs = Vec::new();
        for (k, piece) in text.split('\t').enumerate() {
            let mut run = Run::new();
            if k > 0 {
                run = run.add_tab();
            } else if piece.is_empty() {
                continue;
            }
            if !piece.is_empty() {
                run = run.add_text(xml_safe(piece));
            }
            run = run
                .size(s.half_pts as usize)
                .fonts(RunFonts::new().ascii(&s.font).hi_ansi(&s.font).cs(&s.font).east_asia(&s.font));
            if s.bold {
                run = run.bold();
            }
            if s.italic {
                run = run.italic();
            }
            let light = s.color.iter().all(|&v| v >= 200);
            if s.color != [0, 0, 0] && !(light && !dark_bg) {
                run = run.color(format!("{:02X}{:02X}{:02X}", s.color[0], s.color[1], s.color[2]));
            }
            runs.push(run);
        }
        runs
    }

    fn para(&self, p: &layout::Para, before: f32, dark_bg: bool) -> Paragraph {
        let mut para = Paragraph::new();
        for r in &p.runs {
            for run in self.run(&r.text, r.style, dark_bg) {
                para = para.add_run(run);
            }
        }
        para = para.align(match p.align {
            Align::Left => AlignmentType::Left,
            Align::Center => AlignmentType::Center,
            Align::Right => AlignmentType::Right,
            Align::Justify => AlignmentType::Both,
        });
        let left = p.left.min(self.text_w * 0.6);
        let special = if p.first > 0.0 {
            Some(SpecialIndentType::FirstLine(tw(p.first.min(self.text_w * 0.5))))
        } else if p.first < 0.0 {
            Some(SpecialIndentType::Hanging(tw((-p.first).min(left))))
        } else {
            None
        };
        let right = p.right.min(self.text_w * 0.5);
        if left > 0.0 || special.is_some() || right > 0.0 {
            para = para.indent(Some(tw(left)), special, (right > 0.0).then(|| tw(right)), None);
        }
        for t in &p.tabs {
            if *t < self.text_w {
                para = para.add_tab(Tab::new().val(TabValueType::Left).pos(tw(*t) as usize));
            }
        }
        let mut sp = LineSpacing::new().before(tw(before.max(0.0)) as u32).after(0);
        sp = match p.pitch {
            Some(pitch) => sp.line(tw(pitch)).line_rule(LineSpacingType::Exact),
            None => sp.line(240).line_rule(LineSpacingType::Auto),
        };
        para.line_spacing(sp)
    }

    fn figure(&self, f: &layout::FigureOut, before: f32, max_w: f32) -> Paragraph {
        let mut para = Paragraph::new()
            .align(if f.align == Align::Center { AlignmentType::Center } else { AlignmentType::Left })
            .line_spacing(LineSpacing::new().before(tw(before.max(0.0)) as u32).after(0).line(240).line_rule(LineSpacingType::Auto));
        if let Some((png, pw, ph)) = self.pictures.get(&fig_key(&f.rect)) {
            let (w, h) = (f.rect.w() + 2.0, f.rect.h() + 2.0);
            let scale = (max_w / w).min(self.text_h * 0.95 / h).min(1.0);
            let pic = Pic::new_with_dimensions(png.clone(), *pw, *ph)
                .size((w * scale * EMU_PER_PT) as u32, (h * scale * EMU_PER_PT) as u32);
            para = para.add_run(Run::new().add_image(pic));
            if f.left > 0.0 && f.align != Align::Center {
                para = para.indent(Some(tw(f.left.min(max_w - w * scale).max(0.0))), None, None, None);
            }
        }
        para
    }

    fn table(&self, t: &layout::TableOut, avail: f32) -> Table {
        let total: f32 = t.widths.iter().sum();
        let scale = (avail / total.max(1.0)).min(1.0);
        let grid: Vec<usize> = t.widths.iter().map(|w| tw(w * scale).max(20) as usize).collect();
        let mut rows = Vec::new();
        for (ri, row) in t.rows.iter().enumerate() {
            let mut cells = Vec::new();
            for c in row {
                let w = c.width * scale;
                let mut cell = TableCell::new().width(tw(w).max(20) as usize, WidthType::Dxa);
                if c.span > 1 {
                    cell = cell.grid_span(c.span);
                }
                match c.vmerge {
                    VMerge::Restart => cell = cell.vertical_merge(VMergeType::Restart),
                    VMerge::Continue => cell = cell.vertical_merge(VMergeType::Continue),
                    VMerge::None => {}
                }
                let mut dark = false;
                if let Some(f) = c.fill {
                    let lum = 0.299 * f[0] as f32 + 0.587 * f[1] as f32 + 0.114 * f[2] as f32;
                    dark = lum < 110.0;
                    cell = cell.shading(Shading::new().shd_type(ShdType::Clear).color("auto").fill(format!("{:02X}{:02X}{:02X}", f[0], f[1], f[2])));
                }
                let pad = if t.layout { 0.0 } else { 11.0 };
                let mut last_para = false;
                for b in &c.content {
                    match b {
                        Block::Para(p) => {
                            cell = cell.add_paragraph(self.para(p, p.before, dark));
                            last_para = true;
                        }
                        Block::Figure(f) => {
                            cell = cell.add_paragraph(self.figure(f, f.before.min(12.0), (w - pad).max(10.0)));
                            last_para = true;
                        }
                        Block::Table(inner) => {
                            cell = cell.add_table(self.table(inner, (w - pad).max(10.0)));
                            last_para = false;
                        }
                    }
                }
                if !last_para {
                    // Setiap sel wajib punya paragraf, kalau tidak Word menolak file-nya.
                    cell = cell.add_paragraph(Paragraph::new().line_spacing(LineSpacing::new().after(0)));
                }
                cells.push(cell);
            }
            let mut tr = TableRow::new(cells);
            if let Some(h) = t.heights.get(ri) {
                tr = tr.row_height(*h).height_rule(docx_rs::HeightRule::AtLeast);
            }
            rows.push(tr);
        }
        let mut table = if t.layout {
            Table::without_borders(rows).margins(TableCellMargins::new().margin(0, 0, 0, 0))
        } else {
            Table::new(rows)
        };
        table = table.set_grid(grid).layout(TableLayoutType::Fixed);
        if t.left > 1.0 {
            table = table.indent(tw(t.left.min(self.text_w * 0.5)));
        }
        table
    }
}

fn write_docx(doc: &DocOut, styles: &StyleTable, pictures: &[HashMap<usize, (Vec<u8>, u32, u32)>]) -> Docx {
    // Ukuran halaman dari halaman pertama, margin dari taksiran tata letak.
    let pages = &doc.pages;
    let (pw, ph) = pages.first().map(|p| (p.w, p.h)).unwrap_or((595.0, 842.0));
    let [ml, mr, mt, mb] = doc.margins.map(|m| m.clamp(14.0, 144.0));
    let (ml, mr) = if pw - ml - mr < pw * 0.5 { (72.0f32.min(pw * 0.2), 72.0f32.min(pw * 0.2)) } else { (ml, mr) };
    let (mt, mb) = if ph - mt - mb < ph * 0.5 { (72.0f32.min(ph * 0.15), 72.0f32.min(ph * 0.15)) } else { (mt, mb) };
    let text_w = pw - ml - mr;
    let text_h = ph - mt - mb;

    let main = styles
        .count
        .iter()
        .enumerate()
        .max_by_key(|(_, n)| **n)
        .map(|(i, _)| styles.list[i].clone());
    let mut docx = Docx::new()
        .page_size(tw(pw) as u32, tw(ph) as u32)
        .page_margin(
            PageMargin::new()
                .top(tw(mt))
                .bottom(tw(mb))
                .left(tw(ml))
                .right(tw(mr))
                .header(tw((mt / 2.0).min(36.0)))
                .footer(tw((mb / 2.0).min(36.0))),
        )
        .default_line_spacing(LineSpacing::new().after(0).line(240).line_rule(LineSpacingType::Auto));
    if pw > ph {
        docx = docx.page_orient(docx_rs::PageOrientationType::Landscape);
    }
    if let Some(m) = main {
        docx = docx
            .default_fonts(RunFonts::new().ascii(&m.font).hi_ansi(&m.font).cs(&m.font).east_asia(&m.font))
            .default_size(m.half_pts as usize);
    }

    let empty = HashMap::new();
    // Pemisah halaman paksa hanya bila halaman PDF sebelumnya memang berakhir lebih awal
    // (akhir bab, halaman gambar, halaman kosong). Halaman yang penuh dibiarkan mengalir:
    // selisih kecil metrik font tidak lagi menghasilkan halaman yang nyaris kosong.
    let ended_early = |p: &PageOut| match p.content {
        Some(c) => c.b > mb + 30.0,
        None => true,
    };
    for (pi, page) in pages.iter().enumerate() {
        let w = Writer { styles, pictures: pictures.get(pi).unwrap_or(&empty), text_w, text_h };
        let forced = pi > 0 && ended_early(&pages[pi - 1]);
        let top_gap = if forced || pi == 0 { ((page.h - mt) - page.first_top).clamp(0.0, page.h * 0.6) } else { 0.0 };
        let mut first = true;
        if page.blocks.is_empty() && pi > 0 {
            docx = docx.add_paragraph(Paragraph::new().page_break_before(true));
            continue;
        }
        for b in &page.blocks {
            let brk = first && forced;
            match b {
                Block::Para(p) => {
                    let before = if first { top_gap } else { p.before };
                    docx = docx.add_paragraph(w.para(p, before, false).page_break_before(brk));
                }
                Block::Figure(f) => {
                    let before = if first { top_gap } else { f.before };
                    docx = docx.add_paragraph(w.figure(f, before, text_w).page_break_before(brk));
                }
                Block::Table(t) => {
                    if brk || (first && top_gap > 2.0) {
                        // Pemisah halaman/jarak atas butuh paragraf; buat sekecil mungkin.
                        let gap = if first { (top_gap - 1.0).max(0.0) } else { 0.0 };
                        docx = docx.add_paragraph(
                            Paragraph::new()
                                .page_break_before(brk)
                                .add_run(Run::new().size(2))
                                .line_spacing(LineSpacing::new().before(tw(gap) as u32).after(0).line(20).line_rule(LineSpacingType::Exact)),
                        );
                    } else if t.before > 2.0 {
                        docx = docx.add_paragraph(
                            Paragraph::new()
                                .add_run(Run::new().size(2))
                                .line_spacing(LineSpacing::new().before(tw(t.before - 1.0) as u32).after(0).line(20).line_rule(LineSpacingType::Exact)),
                        );
                    }
                    docx = docx.add_table(w.table(t, text_w));
                }
            }
            first = false;
        }
    }
    // Dokumen yang diakhiri tabel tetap butuh paragraf penutup.
    if matches!(pages.last().and_then(|p| p.blocks.last()), Some(Block::Table(_))) {
        docx = docx.add_paragraph(Paragraph::new().add_run(Run::new().size(2)).line_spacing(LineSpacing::new().after(0).line(20).line_rule(LineSpacingType::Exact)));
    }
    docx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nama_font_dipetakan() {
        assert_eq!(word_font("ABCDEF+TimesNewRomanPSMT", true, false), "Times New Roman");
        assert_eq!(word_font("Arial-BoldMT", false, false), "Arial");
        assert_eq!(word_font("BCDFEE+Calibri-Bold", false, false), "Calibri");
        assert_eq!(word_font("Helvetica", false, false), "Arial");
        assert_eq!(word_font("CMR10", true, false), "Times New Roman");
        assert_eq!(word_font("XYZ+Unknown", true, false), "Times New Roman");
        assert_eq!(word_font("XYZ+Unknown", false, true), "Courier New");
    }

    #[test]
    fn karakter_kontrol_dibersihkan() {
        assert_eq!(xml_safe("baris\u{2}baris\u{1}\u{FFFF} & <ok>"), "baris-baris & <ok>");
    }
}
