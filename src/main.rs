mod app;
mod cli;
mod env;
mod fs;
mod history;
mod init;
mod jump;
mod media;
mod ports;
mod render;
mod stdin;
mod term;
mod tui;
mod ui;
mod video;
mod view;
mod viewer;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    let mut cli = cli::Cli::parse();
    let _spool = match stdin::take(&mut cli) {
        Ok(spool) => spool,
        Err(e) => {
            eprintln!("eyo: {}", fs::explain(std::path::Path::new("stdin"), &e));
            return std::process::ExitCode::from(2);
        }
    };
    app::run(&cli)
}
