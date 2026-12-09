//! Alat uji: konversi PDF ke DOCX dari baris perintah.
//! Pakai: cargo run --release --example pdf2docx -- input.pdf output.docx
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use pdf_catcher::core::{convert, load_pdfium, Reporter};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor");
    let pdfium = load_pdfium(&vendor).expect("pdfium");
    let cancel = AtomicBool::new(false);
    for pair in args.chunks(2) {
        let mut cb = |_, _| {};
        let mut rep = Reporter::new(&cancel, &mut cb);
        let t = std::time::Instant::now();
        match convert::pdf_to_docx(&pdfium, pair[0].as_ref(), None, pair[1].as_ref(), &mut rep) {
            Ok(p) => println!("OK {} ({:.1}s)", p.display(), t.elapsed().as_secs_f32()),
            Err(e) => println!("GAGAL {}: {e}", pair[0]),
        }
    }
}
