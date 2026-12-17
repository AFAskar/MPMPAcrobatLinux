mod attachments;
mod bench;
mod combat;
mod icon_import;
mod pdf;
mod platform;
mod printing;
mod render;
mod runtime;
mod serve;
mod storage;
mod ui;
fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("serve") => serve::main(std::env::args().skip(2).collect()),
        Some("bench") => bench::main(std::env::args().skip(2).collect()),
        Some("-h" | "--help" | "--version") => {
            println!(
                "mpmb-reader {} — native desktop & web reader for MPMB Character Record Sheets\n\
                 Usage:\n  \
                   mpmb-reader [<sheet.pdf>] [--probe <scenario.json> <report.json>]\n  \
                   mpmb-reader serve [--bind 127.0.0.1:8080] [--dir ./sheets] [--git-repo <url>]\n  \
                   mpmb-reader bench [<sheet.pdf> | --synthetic] [--iterations N] [--warmup N] [--skip-render] [--out report.json]\n\
                 PDFium: auto-discovered (MPMB_PDFIUM overrides)\n\
                 Theme: MPMB_THEME=dark|light",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        _ => ui::main(),
    }
}
