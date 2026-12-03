use super::{Archive, media};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

const MARKER: &str = ".a16t-recordings";

pub(super) fn initialize(db: &rusqlite::Connection) -> Result<String> {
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
    pub recording_duration_ms: u64,
}

pub(super) struct ClipFiles {
    dir: PathBuf,
    id: i64,
}

impl ClipFiles {
    pub(super) fn new(dir: PathBuf, id: i64) -> Self {
        Self { dir, id }
    }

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
        ensure!(
            !(dir != self.0.dir
                && dir.file_name().is_some_and(|name| name == "clips")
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
            Ok(()) => media::sync_dir(&parent)?,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e).context("Cannot create the recording folder"),
        }
        verify_private(&dir, self.root())?;
        let marker = dir.join(MARKER);
        if dir != self.0.dir && !self.owns_recording_directory(&dir) {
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

    fn root(&self) -> &Path {
        self.0
            .settings_path
            .parent()
            .expect("settings has a parent directory")
    }

    pub(super) fn recording_directory(&self) -> Result<PathBuf> {
        Ok(self
            .preferences()?
            .recording_directory
            .as_deref()
            .map_or_else(|| self.0.dir.clone(), PathBuf::from))
    }

    fn check_recording_directory(&self, dir: &Path) -> Result<()> {
        verify_private(dir, self.root())
            .with_context(|| format!("Recording folder is unavailable at {}", dir.display()))?;
        ensure!(
            dir == self.0.dir || self.owns_recording_directory(dir),
            "The recording folder at {} does not belong to this archive",
            dir.display()
        );
        Ok(())
    }

    pub(super) fn clip_files(&self, id: i64) -> Result<Option<ClipFiles>> {
        let dir = self.recording_directory()?;
        Ok(self
            .check_recording_directory(&dir)
            .is_ok()
            .then(|| ClipFiles::new(dir, id)))
    }

    pub fn recording_stats(&self) -> Result<RecordingStats> {
        // Queued clips have a published PCM WAV. After encoding, retained_bytes
        // accounts for Opus plus any original WAV retained for debug or transcription.
        Ok(self.db()?.query_row(
            "SELECT count(*), coalesce(sum(CASE WHEN status='queued' AND retained_bytes=0
                THEN samples*2+44 ELSE retained_bytes END), 0), coalesce(sum(samples), 0) / 16
             FROM clips WHERE status IN ('queued','ready','failed')",
            [],
            |row| {
                Ok(RecordingStats {
                    recording_count: row.get(0)?,
                    recording_bytes: row.get(1)?,
                    recording_duration_ms: row.get(2)?,
                })
            },
        )?)
    }

    /// Bring a split archive forward before any capturing, playback or retention.
    pub(super) fn recover_locations(&self) -> Result<()> {
        let has_legacy_paths: bool = self.db()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('clips') WHERE name='recordings_dir')",
            [],
            |row| row.get(0),
        )?;
        let active = self.recording_directory()?;
        self.reconcile_move(&active, has_legacy_paths)?;
        if !has_legacy_paths {
            return Ok(());
        }
        let mut sources = {
            let db = self.db()?;
            let mut stmt = db.prepare(
                "SELECT recordings_dir, max(status NOT IN ('expired', 'incomplete'))
                 FROM clips GROUP BY recordings_dir",
            )?;
            let locations = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, Option<String>>(0)?, row.get::<_, bool>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            locations
                .into_iter()
                .map(|(path, required)| {
                    (
                        path.map_or_else(|| self.0.dir.clone(), PathBuf::from),
                        required,
                    )
                })
                .filter(|(path, required)| {
                    *required || self.check_recording_directory(path).is_ok()
                })
                .map(|(path, _)| path)
                .collect::<HashSet<_>>()
        };
        if self.0.dir.is_dir() {
            sources.insert(self.0.dir.clone());
        }
        sources.remove(&active);
        let commit = || {
            self.db()?
                .execute_batch("ALTER TABLE clips DROP COLUMN recordings_dir")?;
            Ok(())
        };
        if sources.is_empty() {
            return commit();
        }
        self.prepare_recording_directory(active.to_str().context("Invalid recording folder")?)?;
        self.move_recordings(&active, sources.into_iter().collect(), true, commit)
    }

    fn journal_path(&self) -> PathBuf {
        self.root().join("recording-move.json")
    }

    pub(super) fn reconcile_move(&self, active: &Path, has_legacy_paths: bool) -> Result<()> {
        let plan: MovePlan = match File::open(self.journal_path()) {
            Ok(file) => serde_json::from_reader(file).context("Read recording move journal")?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let committed = if plan.legacy {
            !has_legacy_paths
        } else {
            active == plan.target
        };
        media::sync_dir(self.root())?;
        self.finish_move(&plan, committed)
    }

    pub(super) fn move_recordings(
        &self,
        target: &Path,
        sources: Vec<PathBuf>,
        legacy: bool,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut plan = MovePlan {
            legacy,
            target: target.to_owned(),
            sources,
            files: Vec::new(),
        };
        for source in &plan.sources {
            ensure!(
                !target.starts_with(source) && !source.starts_with(target),
                "Choose a recording folder outside the current archive folders"
            );
            self.check_recording_directory(source)?;
        }
        self.check_recording_directory(target)?;
        ensure!(
            missing(&target.join(COPY_PART))?,
            "An unfinished copy is in the recording destination"
        );
        // The encoding worker is paused. Published files stay immutable, so the
        // capture writer and audio readers can continue during the bulk copy.
        let staged = self.stage_move(&mut plan, false).and_then(|()| {
            let io = self
                .0
                .recording_io
                .write()
                .map_err(|_| anyhow::anyhow!("Recording folder unavailable"))?;
            // Pick up the recordings published while the archive was being copied.
            self.stage_move(&mut plan, true)?;
            Ok(io)
        });
        let io = match staged {
            Ok(io) => io,
            Err(error) => {
                let active = self.recording_directory()?;
                self.reconcile_move(&active, legacy)?;
                return Err(error);
            }
        };
        // If the commit returns an I/O error, leave both copies. Recovery resolves
        // the journal from the settings file or the legacy column after the decision is durable.
        commit()?;
        drop(io);
        self.finish_move(&plan, true)?;
        Ok(())
    }

    fn stage_move(&self, plan: &mut MovePlan, include_parts: bool) -> Result<()> {
        let mut names: HashSet<_> = plan
            .files
            .iter()
            .map(|path| path.file_name().unwrap().to_owned())
            .collect();
        let mut known: HashSet<_> = plan.files.iter().cloned().collect();
        let mut added = Vec::new();
        for source in &plan.sources {
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                let name = entry.file_name();
                if !recording_file(&name, include_parts) || !known.insert(entry.path()) {
                    continue;
                }
                ensure!(
                    entry.file_type()?.is_file(),
                    "Recording files must be regular files"
                );
                ensure!(
                    names.insert(name.clone()) && missing(&plan.target.join(&name))?,
                    "A recording named {} already exists in the move destination",
                    name.to_string_lossy()
                );
                added.push(entry.path());
            }
        }
        if added.is_empty() {
            return Ok(());
        }
        let first = plan.files.len();
        plan.files.extend(added);
        media::write_json(&self.journal_path(), plan)?;
        for source in &plan.files[first..] {
            let destination = plan.target.join(source.file_name().unwrap());
            move_copy(source, &destination, &plan.target.join(COPY_PART))?;
        }
        media::sync_dir(&plan.target)?;
        Ok(())
    }

    fn finish_move(&self, plan: &MovePlan, committed: bool) -> Result<()> {
        self.check_recording_directory(&plan.target)?;
        if committed {
            for source in &plan.sources {
                self.check_recording_directory(source)?;
            }
        }
        for source in &plan.files {
            let destination = plan
                .target
                .join(source.file_name().context("Invalid recording file")?);
            if committed {
                ensure!(
                    destination.is_file(),
                    "A copied recording is missing at {}",
                    destination.display()
                );
                media::remove(source)?;
            } else {
                media::remove(&destination)?;
            }
        }
        if committed {
            for source in &plan.sources {
                media::sync_dir(source)?;
            }
        }
        media::remove(&plan.target.join(COPY_PART))?;
        media::sync_dir(&plan.target)?;
        media::remove(&self.journal_path())?;
        media::sync_dir(self.root())
    }

    pub(super) fn recover_wav_cleanup(&self) -> Result<()> {
        let dir = self.recording_directory()?;
        if self.check_recording_directory(&dir).is_err() {
            return Ok(());
        }
        for id in self.ids(
            "SELECT id FROM clips WHERE status='ready' AND keep_wav=0 AND opus_kbps IS NOT NULL
             AND transcription_status IN ('disabled','complete')",
        )? {
            media::remove(&dir.join(format!("{id}.wav")))?;
        }
        Ok(())
    }
}

const COPY_PART: &str = ".a16t-copy.part";

#[derive(Deserialize, Serialize)]
struct MovePlan {
    legacy: bool,
    target: PathBuf,
    sources: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

fn recording_file(name: &std::ffi::OsStr, include_parts: bool) -> bool {
    let Some((id, extension)) = name.to_str().and_then(|s| s.split_once('.')) else {
        return false;
    };
    id.parse::<u64>().is_ok_and(|id| id > 0)
        && (matches!(extension, "wav" | "opus" | "opus.part" | "transcript.txt")
            || (include_parts && extension == "wav.part"))
}

fn missing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn move_copy(source: &Path, destination: &Path, part: &Path) -> Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => return Ok(()),
        Err(e) if matches!(e.kind(), ErrorKind::CrossesDevices | ErrorKind::Unsupported) => (),
        Err(e) => return Err(e).context("Link recording into the destination folder"),
    }
    let mut input = File::open(source)?;
    let mut output = File::create_new(part)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    fs::rename(part, destination)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::store;

    #[test]
    fn interrupted_folder_switch_reconciles_using_the_saved_destination() -> Result<()> {
        for committed in [false, true] {
            let root = tempfile::tempdir()?;
            let archive = store(&root, u64::MAX);
            let session = archive.start_session("test", "live")?;
            let id = archive.save(session, "test", 100, 0, &[8; 32])?;
            let source = archive.recording_directory()?;
            let original = archive.file(id, "wav");
            let target =
                archive.prepare_recording_directory(root.path().join("moved").to_str().unwrap())?;
            let target = PathBuf::from(target);
            let copied = target.join(original.file_name().unwrap());
            let result = archive.move_recordings(&target, vec![source], false, || {
                if committed {
                    media::write_json(
                        &archive.0.settings_path,
                        &serde_json::json!({"recording_directory":target}),
                    )?;
                }
                anyhow::bail!("interrupted switch")
            });
            assert!(result.is_err());
            assert!(original.is_file() && copied.is_file());
            drop(archive);

            let archive = store(&root, u64::MAX);
            assert!(!archive.journal_path().exists());
            assert_eq!(original.exists(), !committed);
            assert_eq!(copied.exists(), committed);
            assert_eq!(
                archive.audio(id)?.unwrap().0,
                if committed { copied } else { original }
            );
        }
        Ok(())
    }
}
