mod app;
mod deletion;
mod integrity;
mod qbittorrent;
mod scanner;
mod torrent;
mod ui;
mod utils;

use anyhow::Result;

fn main() -> Result<()> {
    // Initialize logging
    env_logger::init();

    // Create and run the application
    let mut app = app::App::new()?;
    app.run()?;

    Ok(())
}
