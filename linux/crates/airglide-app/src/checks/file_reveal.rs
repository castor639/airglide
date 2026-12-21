//! Revealing files (Windows `FileRevealChecks.cs`). The check owns
//! `org.freedesktop.FileManager1` on the session bus itself, so no file manager opens.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use super::visual::saved;
use super::{Desk, check, skip};

struct FileManager(Arc<Mutex<Vec<String>>>);

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    #[zbus(name = "ShowItems")]
    fn show_items(&self, uris: Vec<String>, _startup_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(uris);
    }
}

pub async fn show_my_files_selects_the_newest_file(desk: Rc<Desk>) -> Result<()> {
    let shown: Arc<Mutex<Vec<String>>> = Arc::default();
    let bus = zbus::connection::Builder::session()
        .serve_at("/org/freedesktop/FileManager1", FileManager(shown.clone()))
        .build()
        .await?;
    let owned = bus
        .request_name_with_flags(
            "org.freedesktop.FileManager1",
            zbus::fdo::RequestNameFlags::DO_NOT_QUEUE,
        )
        .await;
    if !matches!(owned, Ok(zbus::fdo::RequestNameReply::PrimaryOwner)) {
        skip("Revealing a file: a file manager already owns FileManager1 on this session bus");
        return Ok(());
    }
    desk.ask("Draw a clock showing 10:10 and save it", false)
        .await;
    let newest = saved(&desk.home.join("Pictures"), "svg").pop();
    desk.ask("show my files", false).await;
    let uris = shown.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let name = newest
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().replace(' ', "%20"))
        .unwrap_or_default();
    check(
        desk.reply() == "Here are your files",
        format!(
            "“Show my files” answers “Here are your files” (reply “{}”)",
            desk.reply()
        ),
    )?;
    check(
        uris.len() == 1
            && uris[0].starts_with("file:///")
            && !name.is_empty()
            && uris[0].ends_with(&name),
        format!("The file manager is asked to select the newest file · {uris:?}"),
    )
}
