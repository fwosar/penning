//! GPUI has a file dialog too, but can't tell it which folder to start in.

use std::path::{Path, PathBuf};

use ashpd::desktop::file_chooser::OpenFileRequest;
use ashpd::{Error, WindowIdentifier};
use gpui_kit::*;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use url::Url;

/// Returns `None` if the user didn't pick anything.
pub async fn pick(
    folder: bool,
    start: Option<&Path>,
    cx: &mut AsyncApp,
) -> Result<Option<PathBuf>, Error> {
    let answer = OpenFileRequest::default()
        .identifier(parent(cx).await)
        .modal(true)
        .title(if folder { "Open Folder" } else { "Open File" })
        .directory(folder)
        .current_folder::<&Path>(start)?
        .send()
        .await?
        .response();
    match answer {
        Ok(files) => Ok(files
            .uris()
            .first()
            .and_then(|uri| Url::parse(uri.as_str()).ok()?.to_file_path().ok())),
        Err(Error::Response(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn parent(cx: &mut AsyncApp) -> Option<WindowIdentifier> {
    let window = cx.update(|cx| cx.windows().first().copied())?;
    let (surface, display) = window
        .update(cx, |_, window, _| {
            let surface = HasWindowHandle::window_handle(window).ok()?.as_raw();
            Some((surface, window.display_handle().ok()?.as_raw()))
        })
        .ok()??;
    WindowIdentifier::from_raw_handle(&surface, Some(&display)).await
}
