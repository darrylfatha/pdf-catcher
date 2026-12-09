//! Penyusun tata letak: dari glyph, garis, dan gambar PDF (yang hanya punya posisi)
//! menjadi blok dokumen alir (paragraf, tabel, gambar) dalam urutan baca.
//!
//! Koordinat mengikuti PDF: sumbu y naik ke atas, satuan point.
//! Modul ini tidak tahu apa-apa soal Pdfium maupun DOCX sehingga bisa diuji langsung.

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Tipe dasar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub b: f32,
    pub r: f32,
    pub t: f32,
}

impl Rect {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Rect { l: x0.min(x1), b: y0.min(y1), r: x0.max(x1), t: y0.max(y1) }
    }
    pub fn w(&self) -> f32 {
        self.r - self.l
    }
    pub fn h(&self) -> f32 {
        self.t - self.b
    }
    pub fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }
    pub fn cy(&self) -> f32 {
        (self.b + self.t) / 2.0
    }
    pub fn area(&self) -> f32 {
        self.w().max(0.0) * self.h().max(0.0)
    }
    pub fn union(&self, o: &Rect) -> Rect {
        Rect { l: self.l.min(o.l), b: self.b.min(o.b), r: self.r.max(o.r), t: self.t.max(o.t) }
    }
    pub fn grow(&self, d: f32) -> Rect {
        Rect { l: self.l - d, b: self.b - d, r: self.r + d, t: self.t + d }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x <= self.r && y >= self.b && y <= self.t
    }
    /// Bersentuhan/bertumpuk, dengan toleransi jarak `d`.
    pub fn touches(&self, o: &Rect, d: f32) -> bool {
        self.l - d <= o.r && o.l <= self.r + d && self.b - d <= o.t && o.b <= self.t + d
    }
}

fn v_overlap(a: &Rect, b: &Rect) -> f32 {
    a.t.min(b.t) - a.b.max(b.b)
}

/// Gaya huruf sebuah potongan teks. Nama font sudah dipetakan ke font Word.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub font: String,
    /// Ukuran dalam setengah point (satuan DOCX).
    pub half_pts: u32,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
}

/// Satu karakter yang tampak di halaman.
#[derive(Clone, Debug)]
pub struct Glyph {
    /// `'\u{2}'` = tanda hubung di akhir baris (penanda dari Pdfium).
    pub c: char,
    pub rect: Rect,
    pub size: f32,
    pub style: usize,
    pub bold: bool,
    /// Ada spasi sebelum karakter ini di aliran teks.
    pub space_before: bool,
    /// Ada ganti baris sebelum karakter ini di aliran teks.
    pub break_before: bool,
}

/// Objek path (garis/bidang) di halaman.
#[derive(Clone, Debug, Default)]
pub struct PathInfo {
    pub rect: Rect,
    pub stroked: bool,
    pub filled: bool,
    pub fill: [u8; 3],
    /// Ruas garis lurus (x0, y0, x1, y1) dalam koordinat halaman.
    pub pieces: Vec<[f32; 4]>,
    pub curvy: bool,
    /// Path hanya berupa persegi panjang sejajar sumbu.
    pub rect_like: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PageIn {
    pub w: f32,
    pub h: f32,
    /// Dalam urutan aliran teks PDF.
    pub glyphs: Vec<Glyph>,
    pub paths: Vec<PathInfo>,
    pub images: Vec<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunOut {
    /// Boleh berisi `'\t'` (tab).
    pub text: String,
    pub style: usize,
}

#[derive(Clone, Debug)]
pub struct Para {
    pub runs: Vec<RunOut>,
    pub align: Align,
    /// Indentasi kiri dari tepi kolom (pt).
    pub left: f32,
    /// Indentasi baris pertama relatif `left` (negatif = menggantung).
    pub first: f32,
    /// Indentasi kanan (pt).
    pub right: f32,
    /// Jarak sebelum paragraf (pt).
    pub before: f32,
    /// Jarak antarbaris tetap (pt), jika terukur.
    pub pitch: Option<f32>,
    /// Posisi tab dari tepi kolom (pt).
    pub tabs: Vec<f32>,
    pub size: f32,
    pub top: f32,
}

impl Para {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
}

#[derive(Clone, Debug)]
pub struct FigureOut {
    pub rect: Rect,
    pub align: Align,
    pub left: f32,
    pub before: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VMerge {
    None,
    Restart,
    Continue,
}

#[derive(Clone, Debug)]
pub struct CellOut {
    pub span: usize,
    pub vmerge: VMerge,
    pub width: f32,
    pub fill: Option<[u8; 3]>,
    pub content: Vec<Block>,
}

#[derive(Clone, Debug)]
pub struct TableOut {
    pub widths: Vec<f32>,
    pub heights: Vec<f32>,
    pub rows: Vec<Vec<CellOut>>,
    pub left: f32,
    pub before: f32,
    /// Tabel tata letak (tanpa garis, tanpa padding sel).
    pub layout: bool,
}

#[derive(Clone, Debug)]
pub enum Block {
    Para(Para),
    Table(TableOut),
    Figure(FigureOut),
}

/// Hasil tata letak seluruh dokumen.
#[derive(Clone, Debug, Default)]
pub struct DocOut {
    pub pages: Vec<PageOut>,
    /// Margin kiri, kanan, atas, bawah (pt) yang ditaksir dari seluruh halaman.
    pub margins: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub struct PageOut {
    pub w: f32,
    pub h: f32,
    pub blocks: Vec<Block>,
    /// Batas isi halaman (tanpa header/footer), untuk menaksir margin.
    pub content: Option<Rect>,
    /// Posisi atas blok pertama.
    pub first_top: f32,
}

// ---------------------------------------------------------------------------
// Potongan baris (segmen)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Seg {
    ids: Vec<usize>,
    rect: Rect,
    size: f32,
    bold: bool,
    n: usize,
}

fn make_seg(g: &[Glyph], ids: Vec<usize>) -> Seg {
    let mut rect = g[ids[0]].rect;
    let mut hist: HashMap<i32, usize> = HashMap::new();
    let mut bold = 0;
    for &i in &ids {
        rect = rect.union(&g[i].rect);
        *hist.entry((g[i].size * 2.0).round() as i32).or_default() += 1;
        if g[i].bold {
            bold += 1;
        }
    }
    let size = hist
        .into_iter()
        .max_by_key(|(k, n)| (*n, *k))
        .map(|(k, _)| k as f32 / 2.0)
        .unwrap_or(10.0)
        .max(1.0);
    Seg { n: ids.len(), bold: bold * 2 > ids.len(), ids, rect, size }
}

/// Memotong aliran glyph menjadi potongan baris yang rapat secara horizontal.
fn build_segs(g: &[Glyph], ids: &[usize]) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    for &i in ids {
        let gi = &g[i];
        if let Some(&p) = cur.last() {
            let gp = &g[p];
            let sz = gp.size.max(gi.size).max(1.0);
            let same_line = v_overlap(&gp.rect, &gi.rect) >= 0.5 * gp.rect.h().min(gi.rect.h()).max(0.1);
            let dl = (gi.rect.l - gp.rect.l).abs();
            // Huruf yang dicetak dua kali sedikit bergeser (tebal palsu): ambil sekali.
            // Pergeseran nol persis = bagian ligatur (mis. "ff"), jangan dibuang.
            if same_line && gi.c == gp.c && dl > 0.01 && dl < 0.12 * sz {
                continue;
            }
            // Ligatur ("fi", "fl") dipecah Pdfium menjadi beberapa huruf berkotak sama.
            let ligature = same_line && dl < 0.05 * sz && (gi.rect.r - gp.rect.r).abs() < 0.05 * sz;
            let gap = if ligature { 0.0 } else { gi.rect.l - gp.rect.r };
            // Penanda daftar ("1.", "a)", "•") yang diikuti jarak tab: pisahkan agar jadi butir daftar.
            let after_marker = cur.len() <= 4 && gap > 0.45 * sz && {
                let m: String = cur.iter().map(|&k| g[k].c).collect();
                is_marker(&m)
            };
            if gi.break_before || !same_line || gap > 1.0 * sz || gap < -0.6 * sz || after_marker {
                out.push(make_seg(g, std::mem::take(&mut cur)));
            }
        }
        cur.push(i);
    }
    if !cur.is_empty() {
        out.push(make_seg(g, cur));
    }
    out
}

/// Mengelompokkan segmen per baris (dari atas), tiap baris terurut dari kiri.
fn group_rows(mut segs: Vec<Seg>) -> Vec<Vec<Seg>> {
    segs.sort_by(|a, b| b.rect.t.total_cmp(&a.rect.t).then(a.rect.l.total_cmp(&b.rect.l)));
    let mut rows: Vec<(Rect, Vec<Seg>)> = Vec::new();
    for s in segs {
        let mut placed = false;
        let start = rows.len().saturating_sub(4);
        for (anchor, row) in rows[start..].iter_mut().rev() {
            if v_overlap(anchor, &s.rect) >= 0.5 * anchor.h().min(s.rect.h()).max(0.1) {
                row.push(s.clone());
                placed = true;
                break;
            }
        }
        if !placed {
            rows.push((s.rect, vec![s]));
        }
    }
    rows.into_iter()
        .map(|(_, mut r)| {
            r.sort_by(|a, b| a.rect.l.total_cmp(&b.rect.l));
            r
        })
        .collect()
}

/// Menyatukan segmen bersebelahan di baris yang sama (terpisah karena urutan aliran PDF).
fn merge_rows(segs: Vec<Seg>, g: &[Glyph]) -> Vec<Seg> {
    let mut out = Vec::new();
    for row in group_rows(segs) {
        let mut it = row.into_iter();
        let Some(mut cur) = it.next() else { continue };
        for s in it {
            let sz = cur.size.max(s.size);
            let gap = s.rect.l - cur.rect.r;
            if gap <= 0.5 * sz && gap > -0.3 * sz {
                let mut ids = cur.ids;
                ids.extend(s.ids);
                cur = make_seg(g, ids);
            } else {
                out.push(cur);
                cur = s;
            }
        }
        out.push(cur);
    }
    out
}

fn expand_char(out: &mut String, c: char) {
    match c {
        '\u{FB00}' => out.push_str("ff"),
        '\u{FB01}' => out.push_str("fi"),
        '\u{FB02}' => out.push_str("fl"),
        '\u{FB03}' => out.push_str("ffi"),
        '\u{FB04}' => out.push_str("ffl"),
        c => out.push(c),
    }
}

/// Teks segmen per gaya, dengan spasi disisipkan di celah antarkata.
fn seg_runs(seg: &Seg, g: &[Glyph]) -> Vec<RunOut> {
    let mut runs: Vec<RunOut> = Vec::new();
    let mut prev: Option<&Glyph> = None;
    for &i in &seg.ids {
        let gi = &g[i];
        let mut text = String::new();
        if let Some(p) = prev {
            let gap = gi.rect.l - p.rect.r;
            let ligature = (gi.rect.l - p.rect.l).abs() < 0.05 * gi.size && (gi.rect.r - p.rect.r).abs() < 0.05 * gi.size;
            if !ligature && (gi.space_before || gap > 0.18 * p.size.max(gi.size)) {
                text.push(' ');
            }
        }
        expand_char(&mut text, gi.c);
        match runs.last_mut() {
            Some(r) if r.style == gi.style => r.text.push_str(&text),
            _ => {
                // Spasi pemisah ikut ke potongan sebelumnya agar gaya (mis. garis bawah) tidak terbawa.
                if let (Some(rest), Some(last)) = (text.strip_prefix(' '), runs.last_mut()) {
                    last.text.push(' ');
                    text = rest.to_string();
                }
                runs.push(RunOut { text, style: gi.style });
            }
        }
        prev = Some(gi);
    }
    runs
}

fn seg_text(seg: &Seg, g: &[Glyph]) -> String {
    seg_runs(seg, g).into_iter().map(|r| r.text).collect()
}

// ---------------------------------------------------------------------------
// Header/footer berulang dan nomor halaman
// ---------------------------------------------------------------------------

fn hf_key(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(|c| c.to_lowercase()) {
        if c.is_ascii_digit() {
            continue;
        }
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

fn is_page_number(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    let t = t.trim_matches(|c: char| c == '-' || c == '–' || c == '—' || c == '|' || c.is_whitespace());
    let t = t
        .strip_prefix("halaman")
        .or_else(|| t.strip_prefix("hal."))
        .or_else(|| t.strip_prefix("page"))
        .unwrap_or(t)
        .trim();
    if t.is_empty() {
        return false;
    }
    let words: Vec<&str> = t.split(|c: char| c.is_whitespace() || c == '/').filter(|w| !w.is_empty()).collect();
    let num = |w: &str| w.len() <= 4 && w.chars().all(|c| c.is_ascii_digit());
    let roman = |w: &str| w.len() <= 5 && w.chars().all(|c| "ivxlc".contains(c));
    match words.as_slice() {
        [a] => num(a) || roman(a),
        [a, b] => num(a) && num(b),
        [a, of, b] => num(a) && (*of == "of" || *of == "dari") && num(b),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Garis, tabel, dan gambar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct HRule {
    y: f32,
    x0: f32,
    x1: f32,
}

#[derive(Clone, Copy, Debug)]
struct VRule {
    x: f32,
    y0: f32,
    y1: f32,
}

#[derive(Clone, Copy, Debug)]
struct Fill {
    rect: Rect,
    color: [u8; 3],
}

fn is_whitish(c: [u8; 3]) -> bool {
    c.iter().all(|&v| v >= 245)
}

struct Graphics {
    h: Vec<HRule>,
    v: Vec<VRule>,
    fills: Vec<Fill>,
    strong: Vec<(Rect, bool)>, // (kotak, berupa gambar raster)
}

fn classify(page: &PageIn, skip_images: &HashSet<usize>) -> Graphics {
    let page_area = page.w * page.h;
    let mut gr = Graphics { h: vec![], v: vec![], fills: vec![], strong: vec![] };
    for p in &page.paths {
        let r = p.rect;
        if r.w() < 0.2 && r.h() < 0.2 {
            continue;
        }
        let big = r.area() > 0.6 * page_area;
        let thin = r.w().min(r.h()) <= 3.0;
        if p.rect_like && p.filled && thin {
            if r.w() >= r.h() {
                if r.w() >= 3.0 {
                    gr.h.push(HRule { y: r.cy(), x0: r.l, x1: r.r });
                }
            } else if r.h() >= 3.0 {
                gr.v.push(VRule { x: r.cx(), y0: r.b, y1: r.t });
            }
            continue;
        }
        if p.stroked && !p.curvy {
            let mut axis = true;
            for &[x0, y0, x1, y1] in &p.pieces {
                let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
                if dy <= 1.0 && dx >= 2.0 {
                    gr.h.push(HRule { y: (y0 + y1) / 2.0, x0: x0.min(x1), x1: x0.max(x1) });
                } else if dx <= 1.0 && dy >= 2.0 {
                    gr.v.push(VRule { x: (x0 + x1) / 2.0, y0: y0.min(y1), y1: y0.max(y1) });
                } else if dx.hypot(dy) > 1.0 {
                    axis = false;
                }
            }
            if p.filled && p.rect_like && !big && !is_whitish(p.fill) {
                gr.fills.push(Fill { rect: r, color: p.fill });
            }
            if !axis && !big {
                gr.strong.push((r, false));
            }
            continue;
        }
        if p.filled {
            if p.rect_like && !p.curvy {
                if !big && !is_whitish(p.fill) {
                    gr.fills.push(Fill { rect: r, color: p.fill });
                }
            } else if !big && !is_whitish(p.fill) {
                gr.strong.push((r, false));
            }
            continue;
        }
        if p.curvy && !big {
            gr.strong.push((r, false));
        }
    }
    for (k, im) in page.images.iter().enumerate() {
        if skip_images.contains(&k) {
            continue;
        }
        if im.w() >= 3.0 && im.h() >= 3.0 {
            gr.strong.push((*im, true));
        }
    }
    gr.h = merge_h(std::mem::take(&mut gr.h));
    gr.v = merge_v(std::mem::take(&mut gr.v));
    gr
}

fn merge_h(mut v: Vec<HRule>) -> Vec<HRule> {
    v.sort_by(|a, b| ((a.y * 2.0).round() as i32).cmp(&((b.y * 2.0).round() as i32)).then(a.x0.total_cmp(&b.x0)));
    let mut out: Vec<HRule> = Vec::new();
    for h in v {
        if let Some(last) = out.last_mut() {
            if (last.y - h.y).abs() <= 1.0 && h.x0 <= last.x1 + 1.5 {
                last.x1 = last.x1.max(h.x1);
                continue;
            }
        }
        out.push(h);
    }
    out
}

fn merge_v(mut v: Vec<VRule>) -> Vec<VRule> {
    v.sort_by(|a, b| ((a.x * 2.0).round() as i32).cmp(&((b.x * 2.0).round() as i32)).then(a.y0.total_cmp(&b.y0)));
    let mut out: Vec<VRule> = Vec::new();
    for r in v {
        if let Some(last) = out.last_mut() {
            if (last.x - r.x).abs() <= 1.0 && r.y0 <= last.y1 + 1.5 {
                last.y1 = last.y1.max(r.y1);
                continue;
            }
        }
        out.push(r);
    }
    out
}

struct Uf(Vec<usize>);

impl Uf {
    fn new(n: usize) -> Self {
        Uf((0..n).collect())
    }
    fn find(&mut self, x: usize) -> usize {
        let mut r = x;
        while self.0[r] != r {
            r = self.0[r];
        }
        let mut c = x;
        while self.0[c] != r {
            let n = self.0[c];
            self.0[c] = r;
            c = n;
        }
        r
    }
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // Akar = indeks terkecil (sel kiri-atas).
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0[hi] = lo;
        }
    }
}

fn cluster_vals(mut v: Vec<f32>, tol: f32) -> Vec<f32> {
    v.sort_by(|a, b| a.total_cmp(b));
    let mut groups: Vec<Vec<f32>> = Vec::new();
    for x in v {
        match groups.last_mut() {
            Some(g) if x - g[g.len() - 1] <= tol => g.push(x),
            _ => groups.push(vec![x]),
        }
    }
    groups.into_iter().map(|g| g.iter().sum::<f32>() / g.len() as f32).collect()
}

#[derive(Clone, Debug)]
struct Grid {
    rect: Rect,
    xs: Vec<f32>, // naik
    ys: Vec<f32>, // turun (atas ke bawah)
    owner: Vec<usize>,
    fills: Vec<Option<[u8; 3]>>,
}

impl Grid {
    fn nc(&self) -> usize {
        self.xs.len() - 1
    }
    fn nr(&self) -> usize {
        self.ys.len() - 1
    }
    fn cell_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect.grow(1.0).contains(x, y) {
            return None;
        }
        let c = (0..self.nc()).find(|&c| x < self.xs[c + 1]).unwrap_or(self.nc() - 1);
        let r = (0..self.nr()).find(|&r| y > self.ys[r + 1]).unwrap_or(self.nr() - 1);
        Some(self.owner[r * self.nc() + c])
    }
    /// (r0, c0, r1, c1) dari daerah sel yang dimiliki `root`.
    fn span_of(&self, root: usize) -> (usize, usize, usize, usize) {
        let nc = self.nc();
        let (mut r0, mut c0, mut r1, mut c1) = (usize::MAX, usize::MAX, 0, 0);
        for (i, &o) in self.owner.iter().enumerate() {
            if o == root {
                let (r, c) = (i / nc, i % nc);
                r0 = r0.min(r);
                c0 = c0.min(c);
                r1 = r1.max(r);
                c1 = c1.max(c);
            }
        }
        (r0, c0, r1, c1)
    }
}

fn find_grids(hs: &[HRule], vs: &[VRule], page_area: f32) -> Vec<Grid> {
    let n = hs.len() + vs.len();
    let mut uf = Uf::new(n);
    for (i, h) in hs.iter().enumerate() {
        for (j, v) in vs.iter().enumerate() {
            if v.x >= h.x0 - 2.0 && v.x <= h.x1 + 2.0 && h.y >= v.y0 - 2.0 && h.y <= v.y1 + 2.0 {
                uf.union(i, hs.len() + j);
            }
        }
    }
    let mut comps: HashMap<usize, (Vec<HRule>, Vec<VRule>)> = HashMap::new();
    for i in 0..n {
        let root = uf.find(i);
        let e = comps.entry(root).or_default();
        if i < hs.len() {
            e.0.push(hs[i]);
        } else {
            e.1.push(vs[i - hs.len()]);
        }
    }
    let mut grids = Vec::new();
    for (_, (ch, cv)) in comps {
        if ch.len() < 2 || cv.len() < 2 {
            continue;
        }
        let mut rect = Rect::new(ch[0].x0, ch[0].y, ch[0].x1, ch[0].y);
        for h in &ch {
            rect = rect.union(&Rect::new(h.x0, h.y, h.x1, h.y));
        }
        for v in &cv {
            rect = rect.union(&Rect::new(v.x, v.y0, v.x, v.y1));
        }
        if rect.w() < 20.0 || rect.h() < 8.0 {
            continue;
        }
        let xs = cluster_vals(cv.iter().map(|v| v.x).chain([rect.l, rect.r]).collect(), 3.0);
        let mut ys = cluster_vals(ch.iter().map(|h| h.y).chain([rect.b, rect.t]).collect(), 3.0);
        ys.reverse();
        if xs.len() < 2 || ys.len() < 2 {
            continue;
        }
        let (nr, nc) = (ys.len() - 1, xs.len() - 1);
        if nr * nc == 1 && rect.area() > 0.5 * page_area {
            continue; // bingkai halaman, bukan tabel
        }
        let has_v = |x: f32, y: f32| cv.iter().any(|v| (v.x - x).abs() <= 2.5 && y >= v.y0 - 1.5 && y <= v.y1 + 1.5);
        let has_h = |y: f32, x: f32| ch.iter().any(|h| (h.y - y).abs() <= 2.5 && x >= h.x0 - 1.5 && x <= h.x1 + 1.5);
        let mut cu = Uf::new(nr * nc);
        for r in 0..nr {
            for c in 0..nc {
                let ym = (ys[r] + ys[r + 1]) / 2.0;
                let xm = (xs[c] + xs[c + 1]) / 2.0;
                if c + 1 < nc && !has_v(xs[c + 1], ym) {
                    cu.union(r * nc + c, r * nc + c + 1);
                }
                if r + 1 < nr && !has_h(ys[r + 1], xm) {
                    cu.union(r * nc + c, (r + 1) * nc + c);
                }
            }
        }
        let mut owner: Vec<usize> = (0..nr * nc).map(|i| cu.find(i)).collect();
        // Gabungan sel yang tidak berbentuk persegi panjang tidak didukung DOCX: batalkan.
        let mut g = Grid { rect, xs, ys, owner: owner.clone(), fills: vec![None; nr * nc] };
        let roots: Vec<usize> = {
            let mut r = owner.clone();
            r.sort();
            r.dedup();
            r
        };
        for root in roots {
            let (r0, c0, r1, c1) = g.span_of(root);
            let count = owner.iter().filter(|&&o| o == root).count();
            if count != (r1 - r0 + 1) * (c1 - c0 + 1) {
                for (i, o) in owner.iter_mut().enumerate() {
                    if *o == root {
                        *o = i;
                    }
                }
            }
        }
        g.owner = owner;
        grids.push(g);
    }
    grids.sort_by(|a, b| b.rect.t.total_cmp(&a.rect.t));
    grids
}

// ---------------------------------------------------------------------------
// Urutan baca (XY-cut)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Kind {
    Seg(usize),
    Table(usize),
    Fig(usize),
}

#[derive(Clone, Copy, Debug)]
struct Item {
    kind: Kind,
    rect: Rect,
    n: usize,
}

type Col = (f32, f32);

fn span(items: &[Item], idx: &[usize]) -> Col {
    let l = idx.iter().map(|&i| items[i].rect.l).fold(f32::MAX, f32::min);
    let r = idx.iter().map(|&i| items[i].rect.r).fold(f32::MIN, f32::max);
    (l, r)
}

fn text_like(items: &[Item], idx: &[usize]) -> bool {
    if idx.iter().any(|&i| !matches!(items[i].kind, Kind::Seg(_))) {
        return true;
    }
    if idx.len() < 2 {
        return false;
    }
    let mut n: Vec<usize> = idx.iter().map(|&i| items[i].n).collect();
    n.sort();
    n[n.len() / 2] >= 25
}

fn row_aligned(items: &[Item], a: &[usize], b: &[usize]) -> bool {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if small.is_empty() {
        return false;
    }
    let hits = small
        .iter()
        .filter(|&&i| big.iter().any(|&j| (items[i].rect.b - items[j].rect.b).abs() <= 1.5))
        .count();
    hits * 10 >= small.len() * 6
}

fn y_range(items: &[Item], idx: &[usize]) -> (f32, f32) {
    let b = idx.iter().map(|&i| items[i].rect.b).fold(f32::MAX, f32::min);
    let t = idx.iter().map(|&i| items[i].rect.t).fold(f32::MIN, f32::max);
    (b, t)
}

/// Mencari celah vertikal yang memisahkan kolom teks sungguhan.
fn column_split(items: &[Item], idx: &[usize]) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut sorted = idx.to_vec();
    sorted.sort_by(|&a, &b| items[a].rect.l.total_cmp(&items[b].rect.l));
    let mut best: Option<(f32, usize)> = None;
    let mut cur_r = items[sorted[0]].rect.r;
    for k in 1..sorted.len() {
        let it = &items[sorted[k]];
        let gap = it.rect.l - cur_r;
        if gap >= 4.0 {
            let (left, right) = sorted.split_at(k);
            let (lb, lt) = y_range(items, left);
            let (rb, rt) = y_range(items, right);
            let overlap = lt.min(rt) - lb.max(rb);
            let ok_overlap = overlap > 0.3 * (lt - lb).min(rt - rb);
            let (tl, tr) = (text_like(items, left), text_like(items, right));
            let is_col = ok_overlap && ((tl && tr) || ((tl || tr) && !row_aligned(items, left, right)));
            if is_col && best.map(|(g, _)| gap > g).unwrap_or(true) {
                best = Some((gap, k));
            }
        }
        cur_r = cur_r.max(it.rect.r);
    }
    best.map(|(_, k)| (sorted[..k].to_vec(), sorted[k..].to_vec()))
}

/// Mencari celah horizontal; utamakan celah yang berbatasan dengan elemen lebar.
fn row_split(items: &[Item], idx: &[usize]) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut sorted = idx.to_vec();
    sorted.sort_by(|&a, &b| items[b].rect.t.total_cmp(&items[a].rect.t));
    let (l, r) = span(items, idx);
    let wide = 0.6 * (r - l);
    let mut best: Option<(bool, f32, usize)> = None;
    let mut cur_b = items[sorted[0]].rect.b;
    for k in 1..sorted.len() {
        let it = &items[sorted[k]];
        if it.rect.t < cur_b - 0.01 {
            let gap = cur_b - it.rect.t;
            // Lihat beberapa baris di atas/bawah celah: adakah elemen selebar wilayah?
            let above_wide = sorted[..k].iter().any(|&i| items[i].rect.b <= cur_b + 15.0 && items[i].rect.w() >= wide);
            let below_wide = sorted[k..].iter().any(|&i| items[i].rect.t >= it.rect.t - 15.0 && items[i].rect.w() >= wide);
            let structural = above_wide || below_wide;
            let better = match best {
                None => true,
                Some((s, g, _)) => (structural && !s) || (structural == s && gap > g + 0.01),
            };
            if better {
                best = Some((structural, gap, k));
            }
        }
        cur_b = cur_b.min(it.rect.b);
    }
    best.map(|(_, _, k)| (sorted[..k].to_vec(), sorted[k..].to_vec()))
}

enum Leaf {
    Plain(Vec<usize>, Col),
    /// Blok-blok pendek yang berdampingan (mis. logo | judul | sampul): ditulis sebagai
    /// tabel tanpa garis agar tetap bersebelahan.
    Group { parts: Vec<(Vec<Leaf>, Col)>, rect: Rect },
}

fn seg_count(items: &[Item], idx: &[usize]) -> usize {
    idx.iter().filter(|&&i| matches!(items[i].kind, Kind::Seg(_))).count()
}

fn should_group(items: &[Item], a: &[usize], b: &[usize], page_h: f32) -> bool {
    let long_cols = text_like(items, a) && text_like(items, b) && seg_count(items, a) >= 6 && seg_count(items, b) >= 6;
    let all: Vec<usize> = a.iter().chain(b).copied().collect();
    let (yb, yt) = y_range(items, &all);
    !long_cols && yt - yb < 0.5 * page_h
}

fn split_parts(items: &[Item], idx: Vec<usize>, out: &mut Vec<Vec<usize>>) {
    match column_split(items, &idx) {
        Some((a, b)) => {
            split_parts(items, a, out);
            split_parts(items, b, out);
        }
        None => out.push(idx),
    }
}

fn xy_cut(items: &[Item], idx: Vec<usize>, col: Col, page_h: f32, allow_group: bool, out: &mut Vec<Leaf>) {
    if idx.len() <= 1 {
        if !idx.is_empty() {
            out.push(Leaf::Plain(idx, col));
        }
        return;
    }
    if let Some((a, b)) = column_split(items, &idx) {
        if allow_group && should_group(items, &a, &b, page_h) {
            let mut parts_idx = Vec::new();
            split_parts(items, a, &mut parts_idx);
            split_parts(items, b, &mut parts_idx);
            parts_idx.sort_by(|x, y| span(items, x).0.total_cmp(&span(items, y).0));
            let mut rect = items[idx[0]].rect;
            for &i in &idx {
                rect = rect.union(&items[i].rect);
            }
            let parts = parts_idx
                .into_iter()
                .map(|p| {
                    let c = span(items, &p);
                    let mut v = Vec::new();
                    xy_cut(items, p, c, page_h, false, &mut v);
                    (v, c)
                })
                .collect();
            out.push(Leaf::Group { parts, rect });
            return;
        }
        let (ca, cb) = (span(items, &a), span(items, &b));
        xy_cut(items, a, ca, page_h, allow_group, out);
        xy_cut(items, b, cb, page_h, allow_group, out);
        return;
    }
    if let Some((a, b)) = row_split(items, &idx) {
        if std::env::var_os("PDFCATCHER_DEBUG_CUT").is_some() {
            let (yb, _) = y_range(items, &a);
            let (_, yt) = y_range(items, &b);
            eprintln!("POTONG-BARIS n={} di antara {:.1} dan {:.1}", idx.len(), yb, yt);
        }
        xy_cut(items, a, col, page_h, allow_group, out);
        xy_cut(items, b, col, page_h, allow_group, out);
        return;
    }
    out.push(Leaf::Plain(idx, col));
}

fn leaves_to_units(items: &[Item], leaves: Vec<Leaf>, segs: &[Seg], g: &[Glyph], out: &mut Vec<Unit>) {
    let debug = std::env::var_os("PDFCATCHER_DEBUG_LAYOUT").is_some();
    for leaf in leaves {
        match leaf {
            Leaf::Plain(idx, col) => {
                if debug {
                    let texts: Vec<String> = idx
                        .iter()
                        .map(|&i| match items[i].kind {
                            Kind::Seg(s) => format!("[{:.0},{:.0}] {}", items[i].rect.l, items[i].rect.b, seg_text(&segs[s], g)),
                            Kind::Table(_) => "<tabel>".into(),
                            Kind::Fig(_) => "<gambar>".into(),
                        })
                        .collect();
                    eprintln!("DAUN kolom=({:.0},{:.0}) {:?}", col.0, col.1, texts);
                }
                leaf_units(items, &idx, col, segs, out);
            }
            Leaf::Group { parts, rect } => {
                if debug {
                    eprintln!("GRUP {} bagian", parts.len());
                }
                let mut p_units = Vec::new();
                let mut spans = Vec::new();
                for (leaves, c) in parts {
                    let mut u = Vec::new();
                    leaves_to_units(items, leaves, segs, g, &mut u);
                    p_units.push(u);
                    spans.push(c);
                }
                let col = (rect.l, rect.r);
                out.push(Unit { kind: UnitKind::Group(p_units, spans), col, rect });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unit (baris/tabel/gambar dalam urutan baca) dan paragraf
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Row {
    segs: Vec<Seg>,
    rect: Rect,
    size: f32,
    bold: bool,
    n: usize,
}

impl Row {
    fn new(segs: Vec<Seg>) -> Row {
        let mut rect = segs[0].rect;
        for s in &segs[1..] {
            rect = rect.union(&s.rect);
        }
        let n: usize = segs.iter().map(|s| s.n).sum();
        let main = segs.iter().max_by_key(|s| s.n).unwrap();
        let bold_n: usize = segs.iter().filter(|s| s.bold).map(|s| s.n).sum();
        Row { size: main.size, bold: bold_n * 2 > n, n, rect, segs }
    }
}

#[derive(Clone, Debug)]
enum UnitKind {
    Row(Row),
    Table(usize),
    Fig(usize),
    /// Bagian-bagian berdampingan beserta rentang x masing-masing.
    Group(Vec<Vec<Unit>>, Vec<Col>),
}

#[derive(Clone, Debug)]
struct Unit {
    kind: UnitKind,
    col: Col,
    rect: Rect,
}

fn is_marker(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 5 {
        return false;
    }
    if t.chars().count() == 1 && "•◦▪▫●○■□►▸‣⁃-–—*·➢✓✔❖◆◇→".contains(t) {
        return true;
    }
    let inner = t.trim_start_matches(['(', '[']).trim_end_matches(['.', ')', ']']);
    let had_punct = inner.len() < t.len();
    had_punct
        && !inner.is_empty()
        && inner.len() <= 3
        && (inner.chars().all(|c| c.is_ascii_digit())
            || (inner.len() == 1 && inner.chars().all(|c| c.is_ascii_alphabetic()))
            || inner.chars().all(|c| "ivx".contains(c)))
}

fn starts_with_marker(text: &str) -> bool {
    text.split_whitespace().next().map(|w| is_marker(w) && text.trim().len() > w.len()).unwrap_or(false)
}

struct Ctx<'a> {
    g: &'a [Glyph],
    ratio: f32,
    vocab: &'a Vocab,
}

/// Kosakata dokumen, untuk memutuskan tanda hubung di akhir baris.
#[derive(Default)]
pub struct Vocab {
    words: HashSet<String>,
    hyphenated: HashSet<String>,
    /// Dokumen tampak dipenggal otomatis oleh penata huruf (LaTeX, InDesign).
    /// Word tidak memenggal kata, jadi tanda hubung di akhir baris dokumen Word itu asli.
    auto_hyphen: bool,
}

impl Vocab {
    fn build(pages: &[PageIn]) -> Vocab {
        let mut v = Vocab::default();
        // Pasangan (awal kata sebelum tanda hubung akhir baris, awal baris berikutnya).
        let mut pairs: Vec<(String, String)> = Vec::new();
        for p in pages {
            let mut token = String::new();
            let mut after_hyphen = false;
            let mut pending: Option<String> = None;
            let mut flush = |token: &mut String, after_hyphen: &mut bool, v: &mut Vocab| {
                let t = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\u{2}').to_lowercase();
                if let Some(b) = pending.take() {
                    let n: String = t.chars().take_while(|c| c.is_alphabetic()).collect();
                    if !n.is_empty() {
                        pairs.push((b, n));
                    }
                }
                if let Some(stem) = t.strip_suffix('\u{2}') {
                    let b: String = stem.chars().rev().take_while(|c| c.is_alphabetic()).collect::<Vec<_>>().into_iter().rev().collect();
                    if !b.is_empty() {
                        pending = Some(b);
                    }
                }
                let ends = t.ends_with(['-', '\u{2}']);
                if !t.is_empty() && !ends && !*after_hyphen {
                    if t.contains('-') {
                        v.hyphenated.insert(t.clone());
                    } else if t.chars().all(|c| c.is_alphabetic()) {
                        v.words.insert(t);
                    }
                }
                *after_hyphen = ends;
                token.clear();
            };
            for gl in &p.glyphs {
                if gl.space_before || gl.break_before {
                    flush(&mut token, &mut after_hyphen, &mut v);
                }
                expand_char(&mut token, gl.c);
            }
            flush(&mut token, &mut after_hyphen, &mut v);
        }
        let evidence = pairs.iter().filter(|(b, n)| v.words.contains(&format!("{b}{n}"))).count();
        v.auto_hyphen = evidence >= 2 || (!pairs.is_empty() && evidence * 3 >= pairs.len());
        v
    }

    /// Haruskah "awal-" + "akhir" di pergantian baris disatukan tanpa tanda hubung?
    fn should_join(&self, before: &str, next: &str) -> bool {
        let (b, n) = (before.to_lowercase(), next.to_lowercase());
        if n.starts_with(&b) {
            return false; // kata ulang: baris-baris
        }
        if self.words.contains(&format!("{b}{n}")) {
            return true;
        }
        if self.hyphenated.contains(&format!("{b}-{n}")) || !self.auto_hyphen {
            return false;
        }
        !(self.words.contains(&b) && self.words.contains(&n))
    }
}

struct Acc {
    rows: Vec<Row>,
    col: Col,
    tabbed: bool,
    /// Posisi kiri teks butir daftar (setelah penanda).
    list_l: Option<f32>,
    marker: bool,
}

impl Acc {
    fn pitch(&self) -> Option<f32> {
        if self.rows.len() < 2 {
            return None;
        }
        let mut d: Vec<f32> = self.rows.windows(2).map(|w| w[0].rect.b - w[1].rect.b).collect();
        d.sort_by(|a, b| a.total_cmp(b));
        let p = d[d.len() / 2];
        let size = self.rows[0].size;
        (p >= 0.8 * size && p <= 4.0 * size).then_some(p)
    }
}

fn row_is_tabbed(row: &Row, col: Col) -> bool {
    if row.segs.len() < 2 {
        return false;
    }
    let em = row.size;
    let max_gap = row.segs.windows(2).map(|w| w[1].rect.l - w[0].rect.r).fold(0.0, f32::max);
    let full = row.rect.l <= col.0 + 2.0 * em && row.rect.r >= col.1 - 2.0 * em;
    max_gap > 2.5 * em || !full
}

fn first_word_width(row: &Row, g: &[Glyph]) -> f32 {
    let text = seg_text(&row.segs[0], g);
    let word = text.split_whitespace().next().unwrap_or("");
    let avg = row.rect.w() / row.n.max(1) as f32;
    word.chars().count() as f32 * avg
}

fn continues(a: &Acc, row: &Row, ctx: &Ctx) -> bool {
    let p = a.rows.last().unwrap();
    if a.tabbed && a.list_l.is_none() {
        return false;
    }
    let tabbed = row_is_tabbed(row, a.col);
    let text0 = seg_text(&row.segs[0], ctx.g);
    if (tabbed && is_marker(&text0)) || starts_with_marker(&text0) {
        return false;
    }
    if tabbed {
        return false;
    }
    let size = p.size.max(row.size);
    let em = size;
    let d = p.rect.b - row.rect.b;
    if d <= 0.3 * size {
        return false;
    }
    let limit = match a.pitch() {
        Some(pt) => pt * 1.25 + 0.5,
        None => ctx.ratio * size * 1.3 + 0.5,
    };
    if d > limit {
        return false;
    }
    if (row.size - p.size).abs() > 1.0 || row.bold != p.bold {
        return false;
    }
    if let Some(ll) = a.list_l {
        if (row.rect.l - ll).abs() > 0.8 * em {
            return false;
        }
    } else if a.rows.len() == 1 {
        let full_prev = p.rect.r >= a.col.1 - 2.0 * em;
        if row.rect.l > p.rect.l + 0.8 * em && !(a.marker && full_prev) {
            return false;
        }
        if row.rect.l < p.rect.l - 0.8 * em && !full_prev {
            return false;
        }
    } else {
        let body_l = a.rows[1].rect.l;
        if (row.rect.l - body_l).abs() > 0.8 * em {
            return false;
        }
    }
    // Baris sebelumnya berhenti jauh sebelum tepi kanan padahal kata pertama baris ini muat:
    // berarti baris sebelumnya adalah akhir paragraf.
    let room = a.col.1 - p.rect.r;
    if room > first_word_width(row, ctx.g) + 0.6 * em {
        return false;
    }
    true
}

/// Menyambung teks dua baris; tanda hubung di akhir baris disatukan bila itu pemenggalan kata.
fn join_rows(runs: &mut Vec<RunOut>, next: Vec<RunOut>, vocab: &Vocab) {
    let next_text: String = next.iter().map(|r| r.text.as_str()).collect();
    let next_word: String = next_text.trim_start().chars().take_while(|c| c.is_alphabetic()).collect();
    if let Some(last) = runs.last_mut() {
        let t = last.text.trim_end().to_string();
        last.text = t;
        let ends_hyphen = last.text.ends_with(['-', '\u{2}']);
        if ends_hyphen {
            let before: String = last.text[..last.text.len() - 1]
                .chars()
                .rev()
                .take_while(|c| c.is_alphabetic())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let lower = next_word.chars().next().map(|c| c.is_lowercase()).unwrap_or(false);
            if !before.is_empty() && lower && vocab.should_join(&before, &next_word) {
                last.text.pop(); // pemenggalan kata: satukan
            } else if !before.is_empty() {
                last.text.pop();
                last.text.push('-'); // kata ulang/majemuk: pertahankan tanda hubung
            } else {
                last.text.push(' ');
            }
        } else {
            last.text.push(' ');
        }
    }
    let mut next = next;
    if let Some(first) = next.first_mut() {
        first.text = first.text.trim_start().to_string();
    }
    for r in next {
        match runs.last_mut() {
            Some(l) if l.style == r.style => l.text.push_str(&r.text),
            _ => runs.push(r),
        }
    }
}

fn row_runs(row: &Row, tabbed: bool, g: &[Glyph]) -> Vec<RunOut> {
    let mut runs: Vec<RunOut> = Vec::new();
    for (k, s) in row.segs.iter().enumerate() {
        let mut sr = seg_runs(s, g);
        if k > 0 {
            if let Some(f) = sr.first_mut() {
                f.text.insert(0, if tabbed { '\t' } else { ' ' });
            }
        }
        for r in sr {
            match runs.last_mut() {
                Some(l) if l.style == r.style => l.text.push_str(&r.text),
                _ => runs.push(r),
            }
        }
    }
    runs
}

fn finish_para(a: Acc, before: f32, ctx: &Ctx) -> Para {
    let (cl, cr) = a.col;
    let w = (cr - cl).max(1.0);
    let rows = &a.rows;
    let n = rows.len();
    let size = rows[0].size;
    let em = size;
    let tol = (0.012 * w).max(2.5);
    // Rata kanan-kiri sungguhan berakhir tepat di tepi yang sama.
    let tol_j = 2.0;
    let mid = (cl + cr) / 2.0;
    let align = if a.tabbed || a.list_l.is_some() {
        Align::Left
    } else if n >= 2 {
        let full = rows[..n - 1].iter().filter(|r| r.rect.r >= cr - tol_j).count();
        let centered = rows.iter().all(|r| (r.rect.cx() - mid).abs() <= tol * 1.5) && rows.iter().any(|r| r.rect.l > cl + 2.0 * em);
        if n >= 3 && full * 10 >= (n - 1) * 8 && !centered {
            Align::Justify
        } else if centered {
            Align::Center
        } else if rows.iter().all(|r| r.rect.r >= cr - tol) && rows[0].rect.l > cl + 2.0 * em {
            Align::Right
        } else {
            Align::Left
        }
    } else {
        let r = &rows[0].rect;
        if (r.cx() - mid).abs() <= tol * 1.5 && r.l > cl + 2.0 * em {
            Align::Center
        } else if r.r >= cr - tol && r.l > cl + 0.25 * w {
            Align::Right
        } else {
            Align::Left
        }
    };

    let (mut left, mut first) = (0.0, 0.0);
    if matches!(align, Align::Left | Align::Justify) {
        let body_l = if let Some(ll) = a.list_l {
            ll
        } else if n >= 2 {
            rows[1..].iter().map(|r| r.rect.l).fold(f32::MAX, f32::min)
        } else {
            rows[0].rect.l
        };
        left = (body_l - cl).max(0.0);
        first = rows[0].rect.l - (cl + left);
        if left < 1.5 {
            left = 0.0;
        }
        if first.abs() < 1.5 {
            first = 0.0;
        }
    }

    let mut tabs = Vec::new();
    let mut runs: Vec<RunOut> = Vec::new();
    for (k, row) in rows.iter().enumerate() {
        let tabbed = k == 0 && (a.tabbed || a.list_l.is_some());
        if tabbed {
            for s in &row.segs[1..] {
                tabs.push((s.rect.l - cl).max(0.0));
            }
        }
        let rr = row_runs(row, tabbed || row_is_tabbed(row, a.col), ctx.g);
        if k == 0 {
            runs = rr;
        } else {
            join_rows(&mut runs, rr, ctx.vocab);
        }
    }
    for r in &mut runs {
        r.text = r.text.replace('\u{2}', "-");
    }
    let pitch = a.pitch();
    Para { runs, align, left, first, right: 0.0, before, pitch, tabs, size, top: rows[0].rect.t }
}

fn before_gap(prev: Option<(f32, Col)>, col: Col, top_b: f32, pitch: f32) -> f32 {
    match prev {
        Some((pb, pc)) if (pc.0 - col.0).abs() < 1.0 && (pc.1 - col.1).abs() < 1.0 => (pb - top_b - pitch).clamp(0.0, 200.0),
        _ => 0.0,
    }
}

/// Menyusun unit (dalam urutan baca) menjadi blok.
fn build_blocks(units: Vec<Unit>, ctx: &Ctx, tables: &mut Vec<Option<TableOut>>, figs: &[Rect]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut acc: Option<(Acc, f32)> = None;
    // (posisi bawah blok sebelumnya, kolomnya)
    let mut prev: Option<(f32, Col)> = None;

    fn flush(acc: &mut Option<(Acc, f32)>, blocks: &mut Vec<Block>, prev: &mut Option<(f32, Col)>, ctx: &Ctx) {
        if let Some((a, before)) = acc.take() {
            let col = a.col;
            let bottom = a.rows.last().unwrap().rect.b;
            blocks.push(Block::Para(finish_para(a, before, ctx)));
            *prev = Some((bottom, col));
        }
    }

    for u in units {
        match u.kind {
            UnitKind::Row(row) => {
                if let Some((a, _)) = acc.as_mut() {
                    if a.col == u.col && continues(a, &row, ctx) {
                        if a.marker && a.rows.len() == 1 && a.list_l.is_none() && row.rect.l > a.rows[0].rect.l + 0.8 * row.size {
                            a.list_l = Some(row.rect.l);
                        }
                        a.rows.push(row);
                        continue;
                    }
                }
                flush(&mut acc, &mut blocks, &mut prev, ctx);
                let tabbed = row_is_tabbed(&row, u.col);
                let text0 = seg_text(&row.segs[0], ctx.g);
                let list_l = (tabbed && is_marker(&text0)).then(|| row.segs[1].rect.l);
                let marker = list_l.is_some() || starts_with_marker(&text0);
                let pitch = ctx.ratio * row.size;
                let before = before_gap(prev, u.col, row.rect.b, pitch);
                acc = Some((Acc { rows: vec![row], col: u.col, tabbed, list_l, marker }, before));
            }
            UnitKind::Table(i) => {
                flush(&mut acc, &mut blocks, &mut prev, ctx);
                if let Some(mut t) = tables[i].take() {
                    t.before = before_gap(prev, u.col, u.rect.t, 0.0);
                    t.left = (u.rect.l - u.col.0).max(0.0);
                    blocks.push(Block::Table(t));
                    prev = Some((u.rect.b, u.col));
                }
            }
            UnitKind::Group(parts, spans) => {
                flush(&mut acc, &mut blocks, &mut prev, ctx);
                // Batas sel di tengah celah antarbagian.
                let mut bounds = vec![spans[0].0];
                for w in spans.windows(2) {
                    bounds.push(w[1].0);
                }
                bounds.push(spans[spans.len() - 1].1);
                let mut cells = Vec::new();
                for (k, part) in parts.into_iter().enumerate() {
                    let mut b = build_blocks(part, ctx, tables, figs);
                    let cell_r = bounds[k + 1];
                    for blk in &mut b {
                        if let Block::Para(p) = blk {
                            p.right = (cell_r - spans[k].1 - 1.0).max(0.0);
                        }
                    }
                    if let Some(Block::Para(p)) = b.first_mut() {
                        p.before = 0.0;
                    }
                    cells.push(CellOut { span: 1, vmerge: VMerge::None, width: bounds[k + 1] - bounds[k], fill: None, content: b });
                }
                let widths = bounds.windows(2).map(|w| w[1] - w[0]).collect();
                blocks.push(Block::Table(TableOut {
                    widths,
                    heights: vec![],
                    rows: vec![cells],
                    left: (u.rect.l - u.col.0).max(0.0),
                    before: before_gap(prev, u.col, u.rect.t, 0.0),
                    layout: true,
                }));
                prev = Some((u.rect.b, u.col));
            }
            UnitKind::Fig(i) => {
                flush(&mut acc, &mut blocks, &mut prev, ctx);
                let r = figs[i];
                let (cl, cr) = u.col;
                let mid = (cl + cr) / 2.0;
                let centered = (r.cx() - mid).abs() < 0.08 * (cr - cl) && r.l > cl + 8.0;
                blocks.push(Block::Figure(FigureOut {
                    rect: r,
                    align: if centered { Align::Center } else { Align::Left },
                    left: if centered { 0.0 } else { (r.l - cl).max(0.0) },
                    before: before_gap(prev, u.col, r.t, 0.0),
                }));
                prev = Some((r.b, u.col));
            }
        }
    }
    flush(&mut acc, &mut blocks, &mut prev, ctx);
    blocks
}

/// Baris-baris dari himpunan item dalam satu daun XY-cut, diurutkan dari atas.
fn leaf_units(items: &[Item], idx: &[usize], col: Col, segs: &[Seg], out: &mut Vec<Unit>) {
    let mut leaf_segs = Vec::new();
    let mut others = Vec::new();
    for &i in idx {
        match items[i].kind {
            Kind::Seg(s) => leaf_segs.push(segs[s].clone()),
            Kind::Table(t) => others.push(Unit { kind: UnitKind::Table(t), col, rect: items[i].rect }),
            Kind::Fig(f) => others.push(Unit { kind: UnitKind::Fig(f), col, rect: items[i].rect }),
        }
    }
    let mut units: Vec<Unit> = group_rows(leaf_segs)
        .into_iter()
        .map(|r| {
            let row = Row::new(r);
            Unit { rect: row.rect, kind: UnitKind::Row(row), col }
        })
        .collect();
    units.extend(others);
    units.sort_by(|a, b| b.rect.t.total_cmp(&a.rect.t));
    out.extend(units);
}

// ---------------------------------------------------------------------------
// Halaman dan dokumen
// ---------------------------------------------------------------------------

struct PagePlan {
    units: Vec<Unit>,
    tables: Vec<Option<TableOut>>,
    table_cells: Vec<(Grid, HashMap<usize, Vec<Unit>>)>,
    figs: Vec<Rect>,
    content: Option<Rect>,
    /// Batas kiri/kanan teks (tanpa tabel/gambar).
    text_lr: Option<Col>,
    top_col: Col,
}

/// Rasio jarak antarbaris terhadap ukuran huruf yang paling umum di dokumen.
fn pitch_ratio(plans: &[PagePlan]) -> f32 {
    let mut hist: HashMap<i32, usize> = HashMap::new();
    let mut add = |units: &[Unit]| {
        for w in units.windows(2) {
            if let (UnitKind::Row(a), UnitKind::Row(b)) = (&w[0].kind, &w[1].kind) {
                if w[0].col != w[1].col || (a.size - b.size).abs() > 0.5 {
                    continue;
                }
                let ratio = (a.rect.b - b.rect.b) / a.size.max(1.0);
                if (0.9..3.0).contains(&ratio) {
                    *hist.entry((ratio * 20.0).round() as i32).or_default() += a.n.min(b.n);
                }
            }
        }
    };
    for p in plans {
        add(&p.units);
        for (_, cells) in &p.table_cells {
            for u in cells.values() {
                add(u);
            }
        }
    }
    hist.into_iter().max_by_key(|(k, n)| (*n, -*k)).map(|(k, _)| k as f32 / 20.0).unwrap_or(1.2)
}

fn plan_page(page: &PageIn, flow_ids: Vec<usize>, multi_page: bool, skip_images: &HashSet<usize>) -> PagePlan {
    let g = &page.glyphs;
    let page_area = page.w * page.h;
    let gr = classify(page, skip_images);
    let mut grids = find_grids(&gr.h, &gr.v, page_area);

    // Bidang berwarna: di dalam tabel = arsiran sel, berisi teks = latar, sisanya = grafik.
    // Gambar raster yang tertimpa banyak teks = tanda air/latar: buang sebelum digugus,
    // supaya tidak menyeret gambar lain di dekatnya.
    let mut strong: Vec<(Rect, bool)> = gr
        .strong
        .iter()
        .copied()
        .filter(|(r, raster)| !*raster || g.iter().filter(|gl| r.contains(gl.rect.cx(), gl.rect.cy())).count() <= 150)
        .collect();
    for f in &gr.fills {
        if let Some(gi) = grids.iter().position(|gd| gd.rect.grow(1.0).contains(f.rect.cx(), f.rect.cy())) {
            let gd = &mut grids[gi];
            if let Some(root) = gd.cell_at(f.rect.cx(), f.rect.cy()) {
                let (r0, c0, r1, c1) = gd.span_of(root);
                let cell = Rect::new(gd.xs[c0], gd.ys[r1 + 1], gd.xs[c1 + 1], gd.ys[r0]);
                if f.rect.w() * f.rect.h() >= 0.5 * cell.area() {
                    gd.fills[root] = Some(f.color);
                }
            }
            continue;
        }
        let has_text = g.iter().any(|gl| f.rect.contains(gl.rect.cx(), gl.rect.cy()));
        if !has_text {
            strong.push((f.rect, false));
        }
    }

    // Gugus grafik -> gambar.
    let mut clusters = cluster_rects(&strong);
    // Garis lepas (sumbu grafik) dan kotak-kotak diagram ikut gugus yang disentuhnya.
    for c in clusters.iter_mut() {
        for h in &gr.h {
            let r = Rect::new(h.x0, h.y, h.x1, h.y);
            if c.0.touches(&r, 2.0) && !grids.iter().any(|gd| gd.rect.grow(2.0).contains(r.cx(), r.cy())) {
                c.0 = c.0.union(&r);
            }
        }
        for v in &gr.v {
            let r = Rect::new(v.x, v.y0, v.x, v.y1);
            if c.0.touches(&r, 2.0) && !grids.iter().any(|gd| gd.rect.grow(2.0).contains(r.cx(), r.cy())) {
                c.0 = c.0.union(&r);
            }
        }
    }
    let mut keep_grid = vec![true; grids.len()];
    for c in clusters.iter_mut() {
        for (k, gd) in grids.iter().enumerate() {
            let inside = gd.rect.contains(c.0.cx(), c.0.cy());
            if keep_grid[k] && !inside && c.0.touches(&gd.rect, 4.0) {
                c.0 = c.0.union(&gd.rect);
                keep_grid[k] = false;
            }
        }
    }
    let grids: Vec<Grid> = grids.into_iter().zip(keep_grid).filter(|(_, k)| *k).map(|(g, _)| g).collect();
    let clusters = merge_overlapping(clusters);

    // Label pendek di sekitar grafik vektor ikut menjadi bagian gambar.
    let pre_segs = merge_rows(build_segs(g, &flow_ids), g);
    let mut figs: Vec<(Rect, bool)> = Vec::new();
    let in_zone = |r: &Rect| r.b >= page.h * 0.88 || r.t <= page.h * 0.10;
    let flow_set: HashSet<usize> = flow_ids.iter().copied().collect();
    let dbg = std::env::var_os("PDFCATCHER_DEBUG_LAYOUT").is_some();
    for (mut rect, raster) in clusters {
        if dbg {
            eprintln!("GUGUS raster={raster} {:.0},{:.0}-{:.0},{:.0}", rect.l, rect.b, rect.r, rect.t);
        }
        // Hiasan header/footer (bilah warna, kotak nomor halaman) tidak ikut.
        if multi_page && !raster && in_zone(&rect) {
            continue;
        }
        let hides_hf = (0..g.len()).any(|i| !flow_set.contains(&i) && rect.contains(g[i].rect.cx(), g[i].rect.cy()));
        if hides_hf {
            continue;
        }
        if !raster {
            for s in &pre_segs {
                let text = seg_text(s, g);
                let caption = ["gambar", "fig", "tabel", "table", "grafik", "sumber", "source", "diagram"]
                    .iter()
                    .any(|p| text.trim_start().to_lowercase().starts_with(p));
                if s.n <= 12 && !caption && rect.grow(6.0).touches(&s.rect, 0.0) {
                    rect = rect.union(&s.rect);
                }
            }
        }
        if rect.w() < 6.0 || rect.h() < 6.0 {
            continue;
        }
        let inside: usize = flow_ids.iter().filter(|&&i| rect.contains(g[i].rect.cx(), g[i].rect.cy())).count();
        if !raster && inside > 250 {
            continue; // kotak/latar berisi banyak teks: biarkan teksnya mengalir
        }
        if raster && inside > 150 {
            continue; // gambar di belakang banyak teks: tanda air/latar
        }
        if rect.area() > 0.75 * page_area && inside > 100 {
            continue; // latar satu halaman (mis. hasil pindai + OCR)
        }
        figs.push((rect, raster));
    }

    // Pembagian glyph: sel tabel, gambar (dibuang dari aliran), atau aliran utama.
    let mut cell_ids: Vec<HashMap<usize, Vec<usize>>> = vec![HashMap::new(); grids.len()];
    let mut rest = Vec::new();
    'glyph: for &i in &flow_ids {
        let (x, y) = (g[i].rect.cx(), g[i].rect.cy());
        for (fi, (f, _)) in figs.iter().enumerate() {
            let _ = fi;
            if f.contains(x, y) {
                continue 'glyph;
            }
        }
        for (k, gd) in grids.iter().enumerate() {
            if let Some(root) = gd.cell_at(x, y) {
                cell_ids[k].entry(root).or_default().push(i);
                continue 'glyph;
            }
        }
        rest.push(i);
    }

    let fig_rects: Vec<Rect> = figs.iter().map(|f| f.0).collect();
    let mut fig_in_cell: Vec<Option<(usize, usize)>> = vec![None; fig_rects.len()];
    for (fi, f) in fig_rects.iter().enumerate() {
        for (k, gd) in grids.iter().enumerate() {
            if let Some(root) = gd.cell_at(f.cx(), f.cy()) {
                fig_in_cell[fi] = Some((k, root));
            }
        }
    }

    // Tabel tanpa teks (mis. kotak centang) dibuang.
    let mut table_cells = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut tables: Vec<Option<TableOut>> = Vec::new();
    for (k, gd) in grids.into_iter().enumerate() {
        let has_fig = fig_in_cell.iter().any(|f| matches!(f, Some((t, _)) if *t == k));
        if cell_ids[k].is_empty() && !has_fig {
            continue;
        }
        let mut cells: HashMap<usize, Vec<Unit>> = HashMap::new();
        for (root, ids) in &cell_ids[k] {
            let (r0, c0, r1, c1) = gd.span_of(*root);
            let cell = Rect::new(gd.xs[c0], gd.ys[r1 + 1], gd.xs[c1 + 1], gd.ys[r0]);
            let pad = (cell.w() * 0.1).min(5.4);
            let col = (cell.l + pad, cell.r - pad);
            let segs = merge_rows(build_segs(g, ids), g);
            let units: Vec<Unit> = group_rows(segs)
                .into_iter()
                .map(|r| {
                    let row = Row::new(r);
                    Unit { rect: row.rect, kind: UnitKind::Row(row), col }
                })
                .collect();
            cells.insert(*root, units);
        }
        for (fi, f) in fig_in_cell.iter().enumerate() {
            if let Some((t, root)) = f {
                if *t == k {
                    let (r0, c0, _, c1) = gd.span_of(*root);
                    let _ = r0;
                    let pad = ((gd.xs[c1 + 1] - gd.xs[c0]) * 0.1).min(5.4);
                    let col = (gd.xs[c0] + pad, gd.xs[c1 + 1] - pad);
                    let u = cells.entry(*root).or_default();
                    u.push(Unit { kind: UnitKind::Fig(fi), col, rect: fig_rects[fi] });
                    u.sort_by(|a, b| b.rect.t.total_cmp(&a.rect.t));
                }
            }
        }
        items.push(Item { kind: Kind::Table(tables.len()), rect: gd.rect, n: 0 });
        tables.push(None);
        table_cells.push((gd, cells));
    }
    for (fi, f) in fig_rects.iter().enumerate() {
        if fig_in_cell[fi].is_none() {
            items.push(Item { kind: Kind::Fig(fi), rect: *f, n: 0 });
        }
    }

    let segs = merge_rows(build_segs(g, &rest), g);
    for (k, s) in segs.iter().enumerate() {
        items.push(Item { kind: Kind::Seg(k), rect: s.rect, n: s.n });
    }

    let mut units = Vec::new();
    let mut content = None;
    let mut top_col = (0.0, page.w);
    let text_lr = (!segs.is_empty()).then(|| {
        let l = segs.iter().map(|s| s.rect.l).fold(f32::MAX, f32::min);
        let r = segs.iter().map(|s| s.rect.r).fold(f32::MIN, f32::max);
        (l, r)
    });
    if !items.is_empty() {
        let idx: Vec<usize> = (0..items.len()).collect();
        let col = span(&items, &idx);
        top_col = col;
        let mut leaves = Vec::new();
        xy_cut(&items, idx, col, page.h, true, &mut leaves);
        leaves_to_units(&items, leaves, &segs, g, &mut units);
        let mut c = items[0].rect;
        for it in &items[1..] {
            c = c.union(&it.rect);
        }
        content = Some(c);
    }
    PagePlan { units, tables, table_cells, figs: fig_rects, content, text_lr, top_col }
}

fn cluster_rects(rects: &[(Rect, bool)]) -> Vec<(Rect, bool)> {
    let n = rects.len();
    let mut uf = Uf::new(n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| rects[a].0.l.total_cmp(&rects[b].0.l));
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if rects[j].0.l > rects[i].0.r + 3.0 {
                break;
            }
            if rects[i].0.touches(&rects[j].0, 3.0) {
                uf.union(i, j);
            }
        }
    }
    let mut map: HashMap<usize, (Rect, bool)> = HashMap::new();
    for i in 0..n {
        let root = uf.find(i);
        let e = map.entry(root).or_insert(rects[i]);
        e.0 = e.0.union(&rects[i].0);
        e.1 |= rects[i].1;
    }
    merge_overlapping(map.into_values().collect())
}

fn merge_overlapping(mut v: Vec<(Rect, bool)>) -> Vec<(Rect, bool)> {
    loop {
        let mut merged = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                if v[i].0.touches(&v[j].0, 1.0) {
                    let b = v.remove(j);
                    v[i].0 = v[i].0.union(&b.0);
                    v[i].1 |= b.1;
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            return v;
        }
    }
}

/// Menyusun seluruh dokumen. `pages` berurutan sesuai halaman yang dikonversi.
pub fn layout_document(pages: &[PageIn]) -> DocOut {
    // 1. Header/footer berulang dan nomor halaman.
    let mut zone_keys: Vec<Vec<(String, Vec<usize>, bool)>> = Vec::new();
    let mut key_pages: HashMap<String, usize> = HashMap::new();
    for p in pages {
        let all: Vec<usize> = (0..p.glyphs.len()).collect();
        let mut keys = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for s in merge_rows(build_segs(&p.glyphs, &all), &p.glyphs) {
            let top = s.rect.b >= p.h * 0.90;
            let bottom = s.rect.t <= p.h * 0.08;
            if !(top || bottom) {
                continue;
            }
            let text = seg_text(&s, &p.glyphs);
            let key = format!("{}{}", if top { "T:" } else { "B:" }, hf_key(&text));
            if seen.insert(key.clone()) && key.len() > 4 {
                *key_pages.entry(key.clone()).or_default() += 1;
            }
            if std::env::var_os("PDFCATCHER_DEBUG_LAYOUT").is_some() { eprintln!("ZONA {key:?} angka={}", is_page_number(&text)); }
            keys.push((key, s.ids.clone(), is_page_number(&text)));
        }
        zone_keys.push(keys);
    }
    let n_pages = pages.len();
    let min_repeat = 2usize.max((n_pages as f32 * 0.3).ceil() as usize);

    // Gambar yang berulang di posisi sama pada banyak halaman = tanda air/latar/logo kop.
    let img_key = |r: &Rect| ((r.l / 3.0).round() as i32, (r.b / 3.0).round() as i32, (r.r / 3.0).round() as i32, (r.t / 3.0).round() as i32);
    let mut img_pages: HashMap<(i32, i32, i32, i32), usize> = HashMap::new();
    for p in pages {
        let keys: HashSet<_> = p.images.iter().map(img_key).collect();
        for k in keys {
            *img_pages.entry(k).or_default() += 1;
        }
    }
    let img_repeat = 2usize.max((n_pages as f32 * 0.5).ceil() as usize);

    let mut plans = Vec::new();
    for (pi, p) in pages.iter().enumerate() {
        let mut drop = vec![false; p.glyphs.len()];
        for (key, ids, pnum) in &zone_keys[pi] {
            let repeated = n_pages >= 2 && key.len() > 4 && key_pages.get(key).copied().unwrap_or(0) >= min_repeat;
            if *pnum || repeated {
                for &i in ids {
                    drop[i] = true;
                }
            }
        }
        let flow: Vec<usize> = (0..p.glyphs.len()).filter(|&i| !drop[i]).collect();
        let skip: HashSet<usize> = p
            .images
            .iter()
            .enumerate()
            .filter(|(_, r)| n_pages >= 2 && img_pages.get(&img_key(r)).copied().unwrap_or(0) >= img_repeat)
            .map(|(k, _)| k)
            .collect();
        plans.push(plan_page(p, flow, n_pages >= 2, &skip));
    }

    // 2. Margin dokumen: kiri = median tepi kiri teks; kanan dari tepi kanan terjauh
    //    (teks rata kiri jarang menyentuh margin), disamakan dengan kiri bila berdekatan.
    let pick = |mut v: Vec<f32>, q: f32| -> Option<f32> {
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        Some(v[((v.len() - 1) as f32 * q).round() as usize])
    };
    let w0 = pages.first().map(|p| p.w).unwrap_or(595.0);
    let ml = pick(plans.iter().filter_map(|p| p.text_lr.map(|c| c.0)).collect(), 0.5).unwrap_or(72.0);
    let mut mr = pick(plans.iter().zip(pages).filter_map(|(p, pg)| p.text_lr.map(|c| pg.w - c.1)).collect(), 0.1).unwrap_or(72.0);
    if mr > ml && mr - ml < 0.08 * w0 {
        mr = ml;
    }
    // Atas/bawah: halaman yang penuh menentukan (halaman pendek/akhir bab jangan dihitung).
    let mt = pick(plans.iter().zip(pages).filter_map(|(p, pg)| p.content.map(|c| pg.h - c.t)).collect(), 0.1).unwrap_or(72.0);
    let mb = pick(plans.iter().filter_map(|p| p.content.map(|c| c.b)).collect(), 0.1).unwrap_or(72.0);
    for (plan, pg) in plans.iter_mut().zip(pages) {
        let old = plan.top_col;
        let new = (old.0.min(ml), old.1.max(pg.w - mr));
        for u in plan.units.iter_mut() {
            if u.col == old {
                u.col = new;
            }
        }
    }

    // 3. Paragraf.
    let ratio = pitch_ratio(&plans).clamp(1.0, 2.5);
    let vocab = Vocab::build(pages);
    let mut out = Vec::new();
    for (pi, plan) in plans.into_iter().enumerate() {
        let p = &pages[pi];
        let ctx = Ctx { g: &p.glyphs, ratio, vocab: &vocab };
        let PagePlan { units, mut tables, table_cells, figs, content, .. } = plan;
        for (k, (gd, mut cells)) in table_cells.into_iter().enumerate() {
            tables[k] = Some(build_table(&gd, &mut cells, &ctx, &figs));
        }
        let first_top = units.first().map(|u| u.rect.t).unwrap_or(p.h);
        let blocks = build_blocks(units, &ctx, &mut tables, &figs);
        out.push(PageOut { w: p.w, h: p.h, blocks, content, first_top });
    }
    DocOut { pages: out, margins: [ml, mr, mt, mb] }
}

fn build_table(gd: &Grid, cells: &mut HashMap<usize, Vec<Unit>>, ctx: &Ctx, figs: &[Rect]) -> TableOut {
    let (nr, nc) = (gd.nr(), gd.nc());
    let widths: Vec<f32> = gd.xs.windows(2).map(|w| w[1] - w[0]).collect();
    let heights: Vec<f32> = gd.ys.windows(2).map(|w| w[0] - w[1]).collect();
    let mut rows = Vec::with_capacity(nr);
    for r in 0..nr {
        let mut row = Vec::new();
        let mut c = 0;
        while c < nc {
            let root = gd.owner[r * nc + c];
            let (r0, c0, r1, c1) = gd.span_of(root);
            let span = c1 - c0 + 1;
            let vmerge = if r1 > r0 {
                if r == r0 {
                    VMerge::Restart
                } else {
                    VMerge::Continue
                }
            } else {
                VMerge::None
            };
            let content = if r == r0 {
                let units = cells.remove(&root).unwrap_or_default();
                let mut none = Vec::new();
                let mut blocks = build_blocks(units, ctx, &mut none, figs);
                for b in &mut blocks {
                    if let Block::Para(p) = b {
                        p.before = p.before.min(12.0);
                    }
                }
                if let Some(Block::Para(p)) = blocks.first_mut() {
                    p.before = 0.0;
                }
                blocks
            } else {
                Vec::new()
            };
            row.push(CellOut { span, vmerge, width: widths[c0..=c1].iter().sum(), fill: gd.fills[root], content });
            c += span;
        }
        rows.push(row);
    }
    TableOut { widths, heights, rows, left: 0.0, before: 0.0, layout: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Menaruh teks sebagai glyph berjarak tetap mulai (x, baseline).
    fn put(glyphs: &mut Vec<Glyph>, text: &str, x: f32, base: f32, size: f32, bold: bool) {
        let adv = size * 0.5;
        let mut cx = x;
        let mut space = false;
        let mut first = true;
        for c in text.chars() {
            if c == ' ' {
                space = true;
                cx += adv;
                continue;
            }
            glyphs.push(Glyph {
                c,
                rect: Rect::new(cx, base - 0.22 * size, cx + adv, base + 0.78 * size),
                size,
                style: if bold { 1 } else { 0 },
                bold,
                space_before: space,
                break_before: first,
            });
            first = false;
            space = false;
            cx += adv;
        }
    }

    fn page(glyphs: Vec<Glyph>) -> PageIn {
        PageIn { w: 595.0, h: 842.0, glyphs, paths: vec![], images: vec![] }
    }

    fn paras(out: &DocOut) -> Vec<String> {
        out.pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .filter_map(|b| match b {
                Block::Para(p) => Some(p.text()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn baris_disatukan_jadi_paragraf_dan_judul_terpisah() {
        let mut g = Vec::new();
        put(&mut g, "Judul Besar", 72.0, 760.0, 20.0, true);
        put(&mut g, "Baris pertama yang cukup panjang sampai ke tepi kanan sekali\u{2}", 72.0, 700.0, 12.0, false);
        put(&mut g, "gus berlanjut ke baris kedua yang juga panjang hingga ke tepi.", 72.0, 686.0, 12.0, false);
        put(&mut g, "Akhir.", 72.0, 672.0, 12.0, false);
        // "sekaligus" utuh di tempat lain = bukti pemenggalan otomatis.
        put(&mut g, "Paragraf kedua sekaligus.", 72.0, 630.0, 12.0, false);
        let out = layout_document(&[page(g)]);
        let t = paras(&out);
        assert_eq!(t[0], "Judul Besar");
        assert!(t[1].starts_with("Baris pertama") && t[1].contains("sekaligus berlanjut") && t[1].ends_with("Akhir."), "{t:?}");
        assert_eq!(t[2], "Paragraf kedua sekaligus.");
    }

    #[test]
    fn kata_ulang_tetap_bertanda_hubung() {
        let mut vocab = Vocab { auto_hyphen: true, ..Default::default() };
        let mut runs = vec![RunOut { text: "menyambung baris\u{2}".into(), style: 0 }];
        join_rows(&mut runs, vec![RunOut { text: "baris tersebut".into(), style: 0 }], &vocab);
        assert_eq!(runs[0].text, "menyambung baris-baris tersebut");
        let mut runs = vec![RunOut { text: "optimis\u{2}".into(), style: 0 }];
        join_rows(&mut runs, vec![RunOut { text: "ing the".into(), style: 0 }], &vocab);
        assert_eq!(runs[0].text, "optimising the");
        // Dua kata utuh yang ada di dokumen: kata majemuk, tanda hubung dipertahankan.
        vocab.words.insert("data".into());
        vocab.words.insert("driven".into());
        let mut runs = vec![RunOut { text: "is data\u{2}".into(), style: 0 }];
        join_rows(&mut runs, vec![RunOut { text: "driven".into(), style: 0 }], &vocab);
        assert_eq!(runs[0].text, "is data-driven");
    }

    #[test]
    fn dua_kolom_dibaca_kolom_demi_kolom() {
        let mut g = Vec::new();
        put(&mut g, "Judul Dokumen Dua Kolom", 200.0, 780.0, 16.0, true);
        let left = ["kiri satu baris teks yang panjang sekali", "kiri dua baris teks yang panjang sekali", "kiri tiga baris teks yang panjang selesai"];
        let right = ["kanan satu baris teks yang panjang ok", "kanan dua baris teks yang panjang ok", "kanan tiga baris teks yang panjang selesai"];
        for (i, (l, r)) in left.iter().zip(right.iter()).enumerate() {
            let y = 700.0 - i as f32 * 12.0;
            put(&mut g, l, 50.0, y, 10.0, false);
            put(&mut g, r, 320.0, y, 10.0, false);
        }
        let out = layout_document(&[page(g)]);
        // Kolom pendek berdampingan boleh jadi tabel tata letak: baca isi sel juga.
        fn walk(bs: &[Block], out: &mut Vec<String>) {
            for b in bs {
                match b {
                    Block::Para(p) => out.push(p.text()),
                    Block::Table(t) => t.rows.iter().flatten().for_each(|c| walk(&c.content, out)),
                    _ => {}
                }
            }
        }
        let mut texts = Vec::new();
        out.pages.iter().for_each(|p| walk(&p.blocks, &mut texts));
        let all = texts.join(" | ");
        let pk = all.find("kiri tiga").unwrap();
        let pn = all.find("kanan satu").unwrap();
        assert!(pk < pn, "kolom kiri harus selesai dulu: {all}");
    }

    #[test]
    fn tabel_bergaris_terdeteksi() {
        let mut g = Vec::new();
        let mut paths = Vec::new();
        let xs = [72.0, 200.0, 330.0];
        let ys = [700.0, 680.0, 660.0];
        for &y in &ys {
            paths.push(PathInfo { rect: Rect::new(72.0, y, 330.0, y), stroked: true, pieces: vec![[72.0, y, 330.0, y]], ..Default::default() });
        }
        for &x in &xs {
            paths.push(PathInfo { rect: Rect::new(x, 660.0, x, 700.0), stroked: true, pieces: vec![[x, 660.0, x, 700.0]], ..Default::default() });
        }
        put(&mut g, "Nama", 76.0, 686.0, 10.0, true);
        put(&mut g, "Harga", 204.0, 686.0, 10.0, true);
        put(&mut g, "Kertas & Map", 76.0, 666.0, 10.0, false);
        put(&mut g, "Rp5.000", 204.0, 666.0, 10.0, false);
        let mut p = page(g);
        p.paths = paths;
        let out = layout_document(&[p]);
        let t = out.pages[0].blocks.iter().find_map(|b| if let Block::Table(t) = b { Some(t) } else { None }).expect("ada tabel");
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].len(), 2);
        let cell = |r: usize, c: usize| match &t.rows[r][c].content[0] {
            Block::Para(p) => p.text(),
            _ => String::new(),
        };
        assert_eq!(cell(0, 0), "Nama");
        assert_eq!(cell(1, 0), "Kertas & Map");
        assert_eq!(cell(1, 1), "Rp5.000");
    }

    #[test]
    fn nomor_halaman_dibuang() {
        assert!(is_page_number("3"));
        assert!(is_page_number("- 12 -"));
        assert!(is_page_number("Halaman 2 dari 9"));
        assert!(is_page_number("iv"));
        assert!(!is_page_number("Bab 3"));
        let mut g = Vec::new();
        put(&mut g, "Isi halaman.", 72.0, 700.0, 12.0, false);
        put(&mut g, "7", 297.0, 30.0, 10.0, false);
        let out = layout_document(&[page(g)]);
        assert_eq!(paras(&out), vec!["Isi halaman.".to_string()]);
    }
}
