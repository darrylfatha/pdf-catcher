//! Kompres PDF: tiap halaman digambar ulang menjadi satu gambar JPEG lalu disusun jadi PDF
//! baru, dengan resolusi dan kualitas yang dikecilkan bertahap sampai ukuran file sedekat
//! mungkin dengan target yang diminta pengguna, tanpa melebihinya kalau itu bisa dicapai.
//!
//! Catatan: karena tiap halaman digambar ulang sebagai gambar, teks di PDF hasil tidak lagi
//! bisa diseleksi/dicari walau sebelumnya bisa. Ini sengaja dipilih karena satu-satunya cara
//! yang dapat diandalkan untuk benar-benar mengecilkan ukuran file sampai target tertentu;
//! mengganti gambar yang sudah ada di tempat terbukti tidak mengecilkan ukuran berkas.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use pdfium_render::prelude::*;

use super::{open_pdf, output, pdf_err, Reporter};
use crate::error::AppError;

/// Resolusi dasar (titik per inci) untuk percobaan pertama: cukup tinggi agar teks pada
/// dokumen biasa tetap terbaca jelas.
const BASE_DPI: f32 = 150.0;

/// Pasangan (DPI, kualitas JPEG 1-100) yang dicoba berurutan, dari paling ringan
/// perubahannya ke paling agresif, sampai salah satu cukup kecil.
const CANDIDATES: &[(f32, u8)] = &[
    (BASE_DPI, 82),
    (BASE_DPI, 60),
    (110.0, 55),
    (90.0, 45),
    (72.0, 40),
    (55.0, 32),
    (40.0, 22),
];

/// Mengompres beberapa PDF, masing-masing jadi satu file hasil di `out_dir`, dengan nama
/// yang sama ditambah " (kompres)".
pub fn compress_many(
    pdfium: &Pdfium,
    inputs: &[PathBuf],
    target_bytes: u64,
    out_dir: &Path,
    rep: &mut Reporter,
) -> Result<Vec<PathBuf>, AppError> {
    let total = inputs.len();
    let mut outputs = Vec::with_capacity(total);
    for (i, input) in inputs.iter().enumerate() {
        let stem = format!("{} (kompres)", output::stem_of(input));
        let target_path = output::unique_path(out_dir, &stem, "pdf", &outputs);
        let (path, _size) = compress_to_target(pdfium, input, target_bytes, &target_path, rep)?;
        outputs.push(path);
        rep.step(i + 1, total)?;
    }
    Ok(outputs)
}

/// Mengompres satu PDF. Kalau file sumber sudah lebih kecil dari target, cukup disalin.
/// Kalau tidak, dicoba beberapa tingkat resolusi/kualitas sampai yang pertama pas di bawah
/// target; jika tak satupun cukup, dipakai yang menghasilkan ukuran terkecil.
fn compress_to_target(
    pdfium: &Pdfium,
    input: &Path,
    target_bytes: u64,
    output: &Path,
    rep: &mut Reporter,
) -> Result<(PathBuf, u64), AppError> {
    let original_size = std::fs::metadata(input).map(|m| m.len()).unwrap_or(u64::MAX);
    let tmp = output::temp_for(output);

    if original_size <= target_bytes {
        std::fs::copy(input, &tmp).map_err(AppError::Io)?;
        if let Err(e) = rep.check() {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        output::commit(&tmp, output)?;
        return Ok((output.to_path_buf(), original_size));
    }

    let mut smallest: Option<Vec<u8>> = None;
    let mut hit_target: Option<Vec<u8>> = None;
    for &(dpi, quality) in CANDIDATES {
        rep.check()?;
        let bytes = render_pass(pdfium, input, dpi, quality)?;
        let fits = bytes.len() as u64 <= target_bytes;
        let smaller_than_best = smallest.as_ref().map(|b| bytes.len() < b.len()).unwrap_or(true);
        if smaller_than_best {
            smallest = Some(bytes.clone());
        }
        if fits {
            hit_target = Some(bytes);
            break;
        }
    }

    let bytes = hit_target.or(smallest).ok_or_else(|| AppError::Pdf("Gagal mengompres PDF".into()))?;
    let final_size = bytes.len() as u64;
    std::fs::write(&tmp, &bytes).map_err(AppError::Io)?;
    if let Err(e) = rep.check() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    output::commit(&tmp, output)?;
    Ok((output.to_path_buf(), final_size))
}

/// Membuka `input`, menggambar ulang tiap halamannya sebagai JPEG pada `dpi`/`quality`, lalu
/// menyusunnya jadi PDF baru dan mengembalikan bytenya (belum ditulis ke disk).
fn render_pass(pdfium: &Pdfium, input: &Path, dpi: f32, quality: u8) -> Result<Vec<u8>, AppError> {
    let src = open_pdf(pdfium, input)?;
    let mut dest = pdfium.create_new_pdf().map_err(pdf_err)?;
    let page_count = src.pages().len();

    for p in 0..page_count {
        let page = src.pages().get(p).map_err(pdf_err)?;
        let w_pt = page.width();
        let h_pt = page.height();

        let px = |pt: PdfPoints| -> i32 { ((pt.value * dpi / 72.0).round() as i32).max(1) };
        let bitmap = page.render(px(w_pt), px(h_pt), None).map_err(pdf_err)?;
        let image = bitmap.as_image();

        let rgb = image.to_rgb8();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&rgb)
            .map_err(|e| AppError::Pdf(format!("Gagal mengompres halaman: {e}")))?;

        dest.pages_mut()
            .create_page_at_end(PdfPagePaperSize::Custom(w_pt, h_pt))
            .map_err(pdf_err)
            .and_then(|mut dest_page| {
                let mut obj = PdfPageImageObject::new_from_jpeg_reader(&dest, Cursor::new(jpeg)).map_err(pdf_err)?;
                obj.scale(w_pt.value, h_pt.value).map_err(pdf_err)?;
                dest_page.objects_mut().add_image_object(obj).map_err(pdf_err)
            })?;
    }

    dest.save_to_bytes().map_err(pdf_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Menyiapkan PDF satu halaman berisi satu gambar foto-foto (noise acak, supaya tidak
    /// kompresibel sebagai warna polos) besar, lalu memastikan kompres membuatnya lebih kecil.
    fn make_image_pdf(pdfium: &Pdfium, path: &Path, w: u32, h: u32) {
        let mut doc = pdfium.create_new_pdf().unwrap();
        let mut img = image::RgbImage::new(w, h);
        let mut seed: u32 = 12345;
        for px in img.pixels_mut() {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            let r = (seed >> 24) as u8;
            let g = (seed >> 16) as u8;
            let b = (seed >> 8) as u8;
            *px = image::Rgb([r, g, b]);
        }
        let dyn_img = image::DynamicImage::ImageRgb8(img);
        let w_pt = PdfPoints::new(400.0);
        let h_pt = PdfPoints::new(400.0 * h as f32 / w as f32);
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::Custom(w_pt, h_pt)).unwrap();
        let obj = PdfPageImageObject::new_with_size(&doc, &dyn_img, w_pt, h_pt).unwrap();
        page.objects_mut().add_image_object(obj).unwrap();
        doc.save_to_file(path).unwrap();
    }

    #[test]
    fn kompres_mengecilkan_file_besar() {
        let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor");
        let pdfium = super::super::load_pdfium(&vendor).expect("vendor/pdfium.dll harus ada");

        let dir = std::env::temp_dir().join(format!("pdfcatcher-compress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("besar.pdf");
        make_image_pdf(&pdfium, &src, 1600, 1200);
        let original_size = std::fs::metadata(&src).unwrap().len();

        let cancel = AtomicBool::new(false);
        let mut cb = |_, _| {};
        let mut rep = Reporter::new(&cancel, &mut cb);
        let target = original_size / 4;
        let out_dir = dir.join("hasil");
        std::fs::create_dir_all(&out_dir).unwrap();
        let outputs = compress_many(&pdfium, &[src.clone()], target, &out_dir, &mut rep).unwrap();

        assert_eq!(outputs.len(), 1);
        let result_size = std::fs::metadata(&outputs[0]).unwrap().len();
        assert!(result_size < original_size, "hasil ({result_size}) harus lebih kecil dari asli ({original_size})");

        // Hasil tetap bisa dibuka dan punya jumlah halaman yang sama.
        let doc = pdfium.load_pdf_from_file(&outputs[0], None).unwrap();
        assert_eq!(doc.pages().len(), 1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_sudah_kecil_tidak_diapa_apakan() {
        let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor");
        let pdfium = super::super::load_pdfium(&vendor).expect("vendor/pdfium.dll harus ada");

        let dir = std::env::temp_dir().join(format!("pdfcatcher-compress-kecil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("kecil.pdf");
        make_image_pdf(&pdfium, &src, 20, 20);
        let original_size = std::fs::metadata(&src).unwrap().len();

        let cancel = AtomicBool::new(false);
        let mut cb = |_, _| {};
        let mut rep = Reporter::new(&cancel, &mut cb);
        let out_dir = dir.join("hasil");
        std::fs::create_dir_all(&out_dir).unwrap();
        let outputs = compress_many(&pdfium, &[src.clone()], original_size * 10, &out_dir, &mut rep).unwrap();

        let result_size = std::fs::metadata(&outputs[0]).unwrap().len();
        assert_eq!(result_size, original_size);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
