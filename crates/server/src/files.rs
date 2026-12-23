//! Dateien empfangen und ausliefern. Jede hat ihren eigenen Stream, hinter den Nachrichten und
//! gebremst, solange die Person spricht.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use protocol::net::{Error, FILE_PRIORITY, Pace, read_message, write_message};
use protocol::{File, FileId, FileRequest, MAX_FILE, PeerId, clean_file_name};
use quinn::{Connection, RecvStream, SendStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::store::NO_SPACE;
use crate::{Server, lock, picture, with_store};

/// So lange darf eine Übertragung stillstehen.
const STALLED: Duration = Duration::from_secs(30);
/// Höchstens so schnell, während der Empfänger in einem Gespräch ist. Bytes pro Sekunde.
const RATE_IN_CALL: u32 = 2_000_000;
const CHUNK: usize = 32 * 1024;
/// Bilder zu prüfen braucht viel Speicher, darum eins nach dem anderen.
static CHECKING: Semaphore = Semaphore::const_new(1);

/// Bedient alle weiteren Streams einer Verbindung.
pub async fn serve(
    server: &Arc<Server>,
    connection: &Connection,
    id: PeerId,
    name: &str,
) -> Result<(), Error> {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            stream = connection.accept_bi() => {
                let (send, receive) = stream?;
                tasks.spawn(handle(server.clone(), send, receive, id, name.to_owned()));
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
}

async fn handle(
    server: Arc<Server>,
    mut send: SendStream,
    mut receive: RecvStream,
    id: PeerId,
    name: String,
) -> Result<(), Error> {
    send.set_priority(FILE_PRIORITY)?;
    let request = timeout(STALLED, read_message(&mut receive)).await??;
    match request {
        FileRequest::Upload { name: file, size } => {
            let result = upload(&server, receive, name, file, size).await;
            let result = result.map_err(|e| e.to_string());
            write_message(&mut send, &result).await?;
        }
        FileRequest::Download { id: file, preview } => {
            let find = move |store: &mut crate::store::Store, _: &Server| {
                let path = store.file_for(&name, file, preview)?;
                Ok(path.ok_or("This file no longer exists")?)
            };
            let opened = async {
                let path = with_store(&server, find).await?;
                let file = tokio::fs::File::open(path).await?;
                let size = file.metadata().await?.len();
                Ok::<_, Error>((file, size))
            };
            match opened.await {
                Ok((file, size)) => {
                    write_message(&mut send, &Ok::<_, String>(size)).await?;
                    deliver(&server, id, send, file).await?;
                }
                Err(e) => write_message(&mut send, &Err::<u64, _>(e.to_string())).await?,
            }
        }
    }
    Ok(())
}

async fn deliver(
    server: &Server,
    id: PeerId,
    mut send: SendStream,
    mut file: tokio::fs::File,
) -> Result<(), Error> {
    let mut chunk = vec![0; CHUNK];
    let mut pace = Pace::default();
    loop {
        let n = file.read(&mut chunk).await?;
        if n == 0 {
            return Ok(send.finish()?);
        }
        timeout(STALLED, send.write_all(&chunk[..n])).await??;
        let in_call = {
            let members = lock(&server.members);
            members.all.get(&id).is_some_and(|m| m.peer.voice.is_some())
        };
        pace.wait(n, in_call.then_some(RATE_IN_CALL)).await;
    }
}

/// Verschwindet am Ende wieder, wenn sie niemand umbenannt hat.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Platz, den eine laufende Übertragung noch belegen wird. Sonst reichte er jeder für sich, aber
/// nicht für alle zusammen.
struct Reserved(Arc<Server>, u64);

impl Reserved {
    fn new(server: &Arc<Server>, free: u64, size: u64) -> Result<Self, Error> {
        let before = server.reserved.fetch_add(size, Ordering::Relaxed);
        let reserved = Self(server.clone(), size);
        let needed = before + size + server.min_free.load(Ordering::Relaxed);
        match needed > free {
            true => Err(NO_SPACE.into()),
            false => Ok(reserved),
        }
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.0.reserved.fetch_sub(self.1, Ordering::Relaxed);
    }
}

async fn upload(
    server: &Arc<Server>,
    mut receive: RecvStream,
    owner: String,
    name: String,
    size: u64,
) -> Result<File, Error> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if size > MAX_FILE {
        return Err("The file is larger than 50 MB".into());
    }
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let place = move |store: &mut crate::store::Store, _: &Server| {
        store.make_room(size)?;
        Ok((store.temporary_file(number), store.space()?.free))
    };
    let (path, free) = with_store(server, place).await?;
    let _reserved = Reserved::new(server, free, size)?;
    let path = Temporary(path);
    let mut file = tokio::fs::File::create(&path.0).await?;
    let mut received = 0;
    while let Some(chunk) = timeout(STALLED, receive.read_chunk(CHUNK, true)).await?? {
        received += chunk.bytes.len() as u64;
        if received > size {
            break;
        }
        file.write_all(&chunk.bytes).await?;
    }
    if received != size {
        return Err("The file did not arrive completely".into());
    }
    file.flush().await?;
    drop(file);

    let permit = CHECKING.acquire().await?;
    let work = move || {
        let checked = picture::check(&std::fs::read(&path.0)?);
        if let Some(cleaned) = &checked.cleaned {
            std::fs::write(&path.0, cleaned)?;
        }
        Ok::<_, Error>((path, checked))
    };
    let (path, checked) = tokio::task::spawn_blocking(work).await??;
    drop(permit);
    with_store(server, move |store, _| {
        let size = std::fs::metadata(&path.0)?.len();
        let file = File {
            id: FileId::default(),
            name: clean_file_name(&name),
            size,
            picture: checked.picture,
        };
        store.add_file(&owner, file, &path.0, checked.preview.as_deref())
    })
    .await
}
