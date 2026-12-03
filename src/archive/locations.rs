use super::{Archive, media};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

const MARKER: &str = ".a16t-recordings";

pub(super) fn initialize(db: &Connection) -> Result<String> {
    let has_location: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('clips') WHERE name='recordings_dir')",
        [],
        |row| row.get(0),
    )?;
    if !has_location {
        db.execute("ALTER TABLE clips ADD COLUMN recordings_dir TEXT", [])?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS archive_identity (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1), token TEXT NOT NULL
        );
        INSERT OR IGNORE INTO archive_identity VALUES (1, lower(hex(randomblob(16))));",
    )?;
    Ok(db.query_row(
        "SELECT token FROM archive_identity WHERE singleton=1",
        [],
        |row| row.get(0),
    )?)
}

#[derive(Debug, Serialize)]
pub struct RecordingStats {
    pub recording_count: u64,
    pub recording_bytes: u64,
}

pub(super) struct ClipFiles {
    dir: PathBuf,
    id: i64,
}

impl ClipFiles {
    pub(super) fn path(&self, extension: &str) -> PathBuf {
        self.dir.join(format!("{}.{extension}", self.id))
    }
}

// A private directory and a per-archive marker keep independent databases with
// overlapping clip IDs from overwriting each other's recordings on a shared disk.
fn verify_private(dir: &Path, owner: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    ensure!(meta.is_dir(), "Recording folder must be a directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == fs::metadata(owner)?.uid() && meta.mode() & 0o077 == 0,
            "Use an empty folder owned by A16T with permissions 0700, or enter a new folder name"
        );
    }
    Ok(())
}

impl Archive {
    pub fn default_recording_directory(&self) -> String {
        self.0.dir.to_string_lossy().into_owned()
    }

    /// Validate the selected server-side destination before publishing new settings.
    pub fn prepare_recording_directory(&self, raw: &str) -> Result<String> {
        let path = Path::new(raw);
        ensure!(
            path.is_absolute()
                && path.file_name().is_some()
                && !path.components().any(|c| c == Component::ParentDir)
                && !raw.chars().any(char::is_control),
            "Enter an absolute recording folder on the receiver without '..'"
        );
        let parent = path
            .parent()
            .context("Invalid recording folder")?
            .canonicalize()
            .context("The recording folder's parent directory must exist")?;
        let dir = parent.join(path.file_name().context("Invalid recording folder name")?);
        if dir == self.0.dir {
            return Ok(self.default_recording_directory());
        }
        ensure!(
            !(dir.file_name().is_some_and(|name| name == "clips")
                && parent.join("archive.sqlite3").exists()),
            "This recording folder belongs to another A16T archive"
        );
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e).context("Cannot create the recording folder"),
        }
        verify_private(&dir, &self.0.dir)?;
        let marker = dir.join(MARKER);
        if !self.owns_recording_directory(&dir) {
            ensure!(
                fs::read_dir(&dir)?.next().is_none(),
                "Choose an empty folder or one already used by this archive"
            );
            let mut handle = File::create_new(&marker)?;
            handle.write_all(self.0.archive_token.as_bytes())?;
            handle.sync_all()?;
            #[cfg(unix)]
            File::open(&dir)?.sync_all()?;
        }
        // Existing external media may have become read-only since its last use.
        tempfile::tempfile_in(&dir).context("Recording folder is not writable")?;
        Ok(dir
            .to_str()
            .context("Recording folder must be valid UTF-8")?
            .to_owned())
    }

    fn owns_recording_directory(&self, dir: &Path) -> bool {
        let marker = dir.join(MARKER);
        fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() == 32)
            && fs::read(&marker).is_ok_and(|contents| contents == self.0.archive_token.as_bytes())
    }

    pub(super) fn files_in(&self, id: i64, stored: Option<&str>) -> Option<ClipFiles> {
        let dir = stored.map(Path::new).unwrap_or(&self.0.dir);
        if dir == self.0.dir
            || (verify_private(dir, &self.0.dir).is_ok() && self.owns_recording_directory(dir))
        {
            Some(ClipFiles {
                id,
                dir: dir.to_owned(),
            })
        } else {
            None
        }
    }

    pub(super) fn clip_files(&self, id: i64) -> Result<Option<ClipFiles>> {
        let dir: Option<String> = self.db()?.query_row(
            "SELECT recordings_dir FROM clips WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        Ok(self.files_in(id, dir.as_deref()))
    }

    pub fn recording_stats(&self) -> Result<RecordingStats> {
        // Queued clips have a published PCM WAV. After encoding, retained_bytes
        // accounts for Opus plus any original WAV retained for debug or transcription.
        Ok(self.db()?.query_row(
            "SELECT count(*), coalesce(sum(CASE WHEN status='queued' AND retained_bytes=0
                THEN samples*2+44 ELSE retained_bytes END), 0)
             FROM clips WHERE status IN ('queued','ready','failed')",
            [],
            |row| {
                Ok(RecordingStats {
                    recording_count: row.get(0)?,
                    recording_bytes: row.get(1)?,
                })
            },
        )?)
    }

    /// A crash can leave a WAV pending removal after the ready row was committed.
    /// Fetch directories alongside IDs so a large archive needs only one query.
    pub(super) fn recover_wav_cleanup(&self) -> Result<()> {
        let db = self.db()?;
        let mut stmt = db.prepare(
            "SELECT id, recordings_dir FROM clips
             WHERE status='ready' AND keep_wav=0 AND transcription_status IN ('disabled','complete')"
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let dir: Option<String> = row.get(1)?;
            if let Some(files) = self.files_in(id, dir.as_deref()) {
                media::remove(&files.path("wav"))?;
            }
        }
        Ok(())
    }
}
