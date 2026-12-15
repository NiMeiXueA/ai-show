//! Incremental JSONL reads shared by the three session sources.
use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::Hasher;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::SystemTime;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};

#[derive(PartialEq, Eq)]
pub(crate) struct FileId(u32, u32, u32);

pub(crate) fn file_id(file: &File) -> io::Result<FileId> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The borrowed OS handle stays open for this call and the subsequent reads.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(io::Error::other)?;
    Ok(FileId(info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

pub(crate) struct LogCursor {
    id: FileId,
    modified: SystemTime,
    size: u64,
    parsed: u64,
    edges: u64,
}

pub(crate) struct Update {
    pub cursor: LogCursor,
    pub reset: bool,
    pub bytes: Vec<u8>,
}

// Detect in-place truncation followed by a larger rewrite, even if the header is unchanged.
fn edge_hash(file: &mut File, size: u64) -> io::Result<u64> {
    let mut hasher = DefaultHasher::new();
    let mut buf = [0; 4096];
    let first = size.min(buf.len() as u64);
    file.rewind()?;
    file.read_exact(&mut buf[..first as usize])?;
    hasher.write(&buf[..first as usize]);
    if size > first {
        let last = (size - first).min(buf.len() as u64);
        file.seek(SeekFrom::Start(size - last))?;
        file.read_exact(&mut buf[..last as usize])?;
        hasher.write(&buf[..last as usize]);
    }
    Ok(hasher.finish())
}

pub(crate) fn read_update(path: &Path, previous: Option<&LogCursor>) -> io::Result<Option<Update>> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let size = meta.len();
    let modified = meta.modified()?;
    let id = file_id(&file)?;
    let compressed = path.extension().is_some_and(|ext| ext == "zst");
    let mut from = 0;
    if let Some(old) = previous.filter(|old| old.id == id) {
        if size == old.size && modified == old.modified {
            return Ok(None);
        }
        if !compressed && size > old.size && old.edges == edge_hash(&mut file, old.size)? {
            from = old.parsed;
        }
    }
    let edges = edge_hash(&mut file, size)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = vec![0; (size - from) as usize];
    file.read_exact(&mut bytes)?;
    let parsed = if compressed {
        bytes = zstd::stream::decode_all(&bytes[..])?;
        size
    } else {
        // Leave an incomplete final record on disk, including any split UTF-8 sequence.
        let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(complete);
        from + complete as u64
    };
    Ok(Some(Update {
        cursor: LogCursor { id, modified, size, parsed, edges },
        reset: from == 0,
        bytes,
    }))
}
