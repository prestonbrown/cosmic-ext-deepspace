//! Shows a file in cosmic-ext-previewer: through its D-Bus service, which
//! reuses one window, or by starting the program when there is no service.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const PROGRAM: &str = "cosmic-ext-previewer";
const SERVICE: &str = "io.github.prestonbrown.cosmic-ext-previewer";
/// Interface names and object paths allow no dashes.
const OBJECT: &str = "/io/github/prestonbrown/cosmic_ext_previewer";
const INTERFACE: &str = "io.github.prestonbrown.cosmic_ext_previewer1";
/// Starting the service takes a moment; a hung bus must not swallow the key.
const TIMEOUT: Duration = Duration::from_secs(3);

/// The error is a line for the user.
pub async fn show(path: PathBuf) -> Result<(), String> {
    let uri = crate::actions::file_uri(&path);
    match tokio::time::timeout(TIMEOUT, call_service(&uri)).await {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(_)) => eprintln!("{} preview service failed", crate::app::clock()),
        Err(_) => eprintln!("{} preview service: no answer", crate::app::clock()),
    }
    start_program(&path).map_err(|_| {
        "Previews need the Previewer app (cosmic-ext-previewer), which isn't installed".into()
    })
}

async fn call_service(uri: &str) -> zbus::Result<()> {
    let bus = zbus::Connection::session().await?;
    bus.call_method(
        Some(SERVICE),
        OBJECT,
        Some(INTERFACE),
        "ShowFile",
        &(uri, ""),
    )
    .await?;
    Ok(())
}

fn start_program(path: &Path) -> std::io::Result<()> {
    let mut child = Command::new(PROGRAM)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Collects the exit status, so a closed preview leaves no zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
