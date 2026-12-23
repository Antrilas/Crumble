//! Dateien hoch- und herunterladen. Jede hat ihren eigenen Stream.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use protocol::net::{Error, FILE_PRIORITY, Pace, read_message, write_message};
use protocol::{File, FileId, FileRequest, MAX_FILE};
use quinn::{Connection, RecvStream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// Höchstens so schnell während eines Gesprächs, in Bytes pro Sekunde. Der Weg nach draußen ist
/// zu Hause meist der langsamste.
const RATE_IN_CALL: u32 = 500_000;
const CHUNK: usize = 16 * 1024;

#[derive(Clone)]
pub enum Source {
    Path(PathBuf),
    Data(Arc<[u8]>),
}

pub enum Step<T> {
    /// In Prozent.
    Progress(u8),
    Done(T),
    Failed(String),
}

/// Meldet jeden Prozentwert nur einmal.
struct Progress<F> {
    size: u64,
    done: u64,
    percent: u8,
    report: F,
}

impl<F: Fn(u8)> Progress<F> {
    fn new(size: u64, report: F) -> Self {
        Self {
            size: size.max(1),
            done: 0,
            percent: 0,
            report,
        }
    }

    fn add(&mut self, bytes: usize) {
        self.done += bytes as u64;
        let percent = (self.done * 100 / self.size).min(100) as u8;
        if percent != self.percent {
            self.percent = percent;
            (self.report)(percent);
        }
    }
}

pub async fn upload(
    connection: Connection,
    name: String,
    source: Source,
    in_call: impl Fn() -> bool,
    report: impl Fn(u8),
) -> Result<File, Error> {
    let (size, mut content): (_, Box<dyn AsyncRead + Send + Unpin>) = match source {
        Source::Path(path) => {
            let file = tokio::fs::File::open(path).await?;
            (file.metadata().await?.len(), Box::new(file))
        }
        Source::Data(data) => (data.len() as u64, Box::new(std::io::Cursor::new(data))),
    };
    let (mut send, mut receive) = connection.open_bi().await?;
    send.set_priority(FILE_PRIORITY)?;
    write_message(&mut send, &FileRequest::Upload { name, size }).await?;
    let mut progress = Progress::new(size, report);
    let mut pace = Pace::default();
    let mut chunk = vec![0; CHUNK];
    loop {
        let n = content.read(&mut chunk).await?;
        // Lehnt der Server vorzeitig ab, steht der Grund in seiner Antwort.
        if n == 0 || send.write_all(&chunk[..n]).await.is_err() {
            break;
        }
        progress.add(n);
        pace.wait(n, in_call().then_some(RATE_IN_CALL)).await;
    }
    let _ = send.finish();
    Ok(read_message::<Result<File, String>>(&mut receive).await??)
}

async fn request(
    connection: &Connection,
    id: FileId,
    preview: bool,
) -> Result<(u64, RecvStream), Error> {
    let (mut send, mut receive) = connection.open_bi().await?;
    write_message(&mut send, &FileRequest::Download { id, preview }).await?;
    let size = read_message::<Result<u64, String>>(&mut receive).await??;
    if size > MAX_FILE {
        return Err("The file is too large".into());
    }
    Ok((size, receive))
}

pub async fn load(connection: Connection, id: FileId, preview: bool) -> Result<Vec<u8>, Error> {
    let (size, mut receive) = request(&connection, id, preview).await?;
    let data = receive.read_to_end(size as usize).await?;
    if data.len() as u64 != size {
        return Err("The file did not arrive completely".into());
    }
    Ok(data)
}

/// Schreibt erst daneben, damit nie eine halbe Datei unter dem richtigen Namen liegt.
pub async fn save(
    connection: Connection,
    id: FileId,
    path: &Path,
    report: impl Fn(u8),
) -> Result<(), Error> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = Temporary(part.into());
    let (size, mut receive) = request(&connection, id, false).await?;
    let mut file = tokio::fs::File::create(&part.0).await?;
    let mut progress = Progress::new(size, report);
    while let Some(chunk) = receive.read_chunk(64 * 1024, true).await? {
        file.write_all(&chunk.bytes).await?;
        progress.add(chunk.bytes.len());
    }
    file.flush().await?;
    drop(file);
    if progress.done != size {
        return Err("The file did not arrive completely".into());
    }
    std::fs::rename(&part.0, path)?;
    // Windows warnt damit vor dem Öffnen von Programmen, wie bei Downloads im Browser.
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    Ok(())
}

/// Verschwindet am Ende wieder, wenn sie niemand umbenannt hat.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
