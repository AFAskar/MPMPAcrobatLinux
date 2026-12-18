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
        _ => ui::main(),
    }
}
