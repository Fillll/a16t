use super::{Archive, Speech, media};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs, io,
    path::Path,
    sync::{MutexGuard, atomic::Ordering},
};

const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    OpusCompact,
    #[default]
    OpusBalanced,
    OpusHigh,
    Wav,
}

#[derive(Serialize)]
struct AudioOption {
    id: AudioFormat,
    label: &'static str,
    bitrate: u32,
    header_bytes: u32,
}

impl AudioFormat {
    pub(super) fn opus_kbps(self) -> Option<u16> {
        match self {
            Self::OpusCompact => Some(12),
            Self::OpusBalanced => Some(20),
            Self::OpusHigh => Some(32),
            Self::Wav => None,
        }
    }

    fn option(self) -> AudioOption {
        let label = match self {
            Self::OpusCompact => "Opus · Compact",
            Self::OpusBalanced => "Opus · Balanced",
            Self::OpusHigh => "Opus · High",
            Self::Wav => "WAV · Lossless",
        };
        AudioOption {
            id: self,
            label,
            bitrate: self
                .opus_kbps()
                .map_or(16_000 * 16, |rate| u32::from(rate) * 1000),
            header_bytes: if self.opus_kbps().is_some() { 150 } else { 44 },
        }
    }
}

/// Only overrides are persisted; a new archive continues to use its launch options.
#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Preferences {
    provider: Option<String>,
    pub(super) openai_api_key: Option<String>,
    retention_mib: Option<u64>,
    pub(super) recording_directory: Option<String>,
    #[serde(default)]
    pub(super) audio_format: AudioFormat,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdate {
    pub transcription_enabled: Option<bool>,
    pub openai_api_key: Option<String>,
    pub retention_mib: Option<u64>,
    pub recording_directory: Option<String>,
    pub audio_format: Option<AudioFormat>,
}

#[derive(Serialize)]
pub struct WatchboardSettings {
    pub transcription_enabled: bool,
    pub transcription_provider: String,
    pub transcription_enable_provider: &'static str,
    pub openai_key_configured: bool,
    pub retention_mib: u64,
    pub recording_directory: String,
    pub audio_format: AudioFormat,
    audio_formats: [AudioOption; 4],
    #[serde(flatten)]
    pub recordings: super::RecordingStats,
}

impl Preferences {
    pub(super) fn load(path: &Path) -> Result<Self> {
        match fs::File::open(path) {
            Ok(file) => serde_json::from_reader(file).context("read Watchboard settings"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("open Watchboard settings"),
        }
    }

    pub(super) fn speech(&self, initial: &Speech) -> Speech {
        let mut speech = initial.clone();
        if let Some(provider) = &self.provider {
            speech.provider.clone_from(provider);
            if provider == "openai" && initial.provider != "openai" {
                speech.model =
                    env::var("A16T_OPENAI_MODEL").unwrap_or_else(|_| "gpt-4o-transcribe".into());
            } else if provider == "none" {
                speech.model.clear();
            }
        }
        speech
    }

    pub(super) fn budget(&self, initial_bytes: u64) -> u64 {
        self.retention_mib
            .map_or(initial_bytes, |mib| mib.saturating_mul(MIB))
    }

    fn enable_provider(&self, initial: &Speech) -> &'static str {
        if initial.provider == "local" && self.openai_api_key.is_none() {
            "local"
        } else {
            "openai"
        }
    }

    fn has_key(&self) -> bool {
        self.openai_api_key.is_some() || Speech::env_key().is_some()
    }
}

impl Archive {
    pub(super) fn preferences(&self) -> Result<MutexGuard<'_, Preferences>> {
        self.0
            .settings
            .lock()
            .map_err(|_| anyhow::anyhow!("settings unavailable"))
    }

    pub fn settings(&self) -> Result<WatchboardSettings> {
        let settings = self.preferences()?;
        let provider = settings.speech(&self.0.speech).provider;
        let stats = self.recording_stats()?;
        Ok(WatchboardSettings {
            transcription_enabled: provider != "none",
            transcription_provider: provider,
            transcription_enable_provider: settings.enable_provider(&self.0.speech),
            openai_key_configured: settings.has_key(),
            retention_mib: settings.budget(self.0.budget) / MIB,
            recording_directory: settings
                .recording_directory
                .clone()
                .unwrap_or_else(|| self.default_recording_directory()),
            audio_format: settings.audio_format,
            audio_formats: [
                AudioFormat::OpusCompact,
                AudioFormat::OpusBalanced,
                AudioFormat::OpusHigh,
                AudioFormat::Wav,
            ]
            .map(AudioFormat::option),
            recordings: stats,
        })
    }

    pub fn update_settings(&self, request: SettingsUpdate) -> Result<()> {
        let _update = self
            .0
            .settings_update
            .lock()
            .map_err(|_| anyhow::anyhow!("Settings unavailable"))?;
        let mut next = self.preferences()?.clone();
        if let Some(key) = request.openai_api_key.filter(|s| !s.is_empty()) {
            ensure!(
                key.len() <= 2048 && key.bytes().all(|c| c.is_ascii_graphic()),
                "Enter an OpenAI key without spaces or line breaks."
            );
            next.openai_api_key = Some(key);
        }
        if let Some(enabled) = request.transcription_enabled {
            let provider = if enabled {
                next.enable_provider(&self.0.speech)
            } else {
                "none"
            };
            ensure!(
                provider != "openai" || next.has_key(),
                "Add an OpenAI API key before enabling transcription."
            );
            next.provider = Some(provider.to_owned());
        }
        if let Some(mib) = request.retention_mib {
            ensure!(
                mib <= i64::MAX as u64 / MIB,
                "The retention limit is too large."
            );
            next.retention_mib = Some(mib);
        }
        if let Some(format) = request.audio_format {
            next.audio_format = format;
        }
        if let Some(directory) = request.recording_directory {
            let _worker = self
                .0
                .worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Archive worker unavailable"))?;
            let active = self.recording_directory()?;
            self.reconcile_move(&active, false)?;
            let path = self.prepare_recording_directory(&directory)?;
            let target = Path::new(&path);
            if target != active {
                next.recording_directory =
                    (path != self.default_recording_directory()).then(|| path.clone());
                return self
                    .move_recordings(target, vec![active], false, || self.save_settings(next));
            }
        }
        self.save_settings(next)
    }

    fn save_settings(&self, next: Preferences) -> Result<()> {
        let path = &self.0.settings_path;
        let directory = path.parent().context("Missing settings directory")?;
        let mut current = self.preferences()?;
        media::replace_json(path, directory, &next)
            .context("Could not save Watchboard settings")?;
        *current = next;
        self.0.settings_changed.store(true, Ordering::Release);
        media::sync_dir(directory)
    }

    pub(super) fn apply_settings_to_archive(&self) -> Result<()> {
        let provider = self.preferences()?.speech(&self.0.speech).provider;
        self.db()?.execute(
            "UPDATE clips SET transcription_status='pending',status='queued',error=NULL
             WHERE transcription_status='paused' AND provider=?1 AND status='ready'",
            [&provider],
        )?;
        self.prune()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::store;

    #[test]
    fn local_transcription_resumes_without_key_and_can_switch_to_openai() -> Result<()> {
        let root = tempfile::tempdir()?;
        let archive = Archive::open_with(
            root.path().into(),
            false,
            MIB,
            Speech {
                provider: "local".into(),
                model: "test-model".into(),
                whisper_bin: "test-whisper".into(),
            },
        )?;
        archive.update_settings(SettingsUpdate {
            transcription_enabled: Some(false),
            ..Default::default()
        })?;
        assert_eq!(archive.settings()?.transcription_enable_provider, "local");
        archive.update_settings(SettingsUpdate {
            transcription_enabled: Some(true),
            ..Default::default()
        })?;
        assert_eq!(archive.settings()?.transcription_provider, "local");
        archive.update_settings(SettingsUpdate {
            openai_api_key: Some("test-key".into()),
            transcription_enabled: Some(true),
            ..Default::default()
        })?;
        let settings = archive.settings()?;
        assert_eq!(settings.transcription_enable_provider, "openai");
        assert_eq!(settings.transcription_provider, "openai");
        Ok(())
    }

    #[test]
    fn saved_settings_apply_to_new_clips_and_survive_restarts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let archive = store(&root, 10 * MIB);
        let session = archive.start_session("test", "replay")?;
        let old = archive.save(session, "test", 100, 0, &[0; 640])?;
        archive.update_settings(SettingsUpdate {
            transcription_enabled: Some(true),
            openai_api_key: Some("test-key-for-local-fixture".into()),
            retention_mib: Some(8),
            ..Default::default()
        })?;
        let settings = archive.settings()?;
        assert!(settings.transcription_enabled && settings.openai_key_configured);
        assert_eq!(settings.transcription_provider, "openai");
        assert!(!serde_json::to_string(&settings)?.contains("test-key-for-local-fixture"));
        let cloud = archive.save(session, "test", 100, 1000, &[0; 640])?;
        archive.update_settings(SettingsUpdate {
            transcription_enabled: Some(false),
            ..Default::default()
        })?;
        archive.process_pending()?;
        let clips = archive.recent()?;
        assert_eq!(
            clips
                .iter()
                .find(|c| c.id == old)
                .unwrap()
                .transcription_status,
            "disabled"
        );
        assert_eq!(
            clips
                .iter()
                .find(|c| c.id == cloud)
                .unwrap()
                .transcription_status,
            "paused"
        );
        drop(archive);
        let archive = store(&root, 500 * MIB);
        let settings = archive.settings()?;
        assert_eq!(settings.retention_mib, 8);
        assert!(!settings.transcription_enabled);
        assert!(settings.openai_key_configured);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&archive.0.settings_path)?.permissions().mode() & 0o077,
                0
            );
        }
        // Re-enable using the stored key: only previously opted-in jobs resume.
        archive.update_settings(SettingsUpdate {
            transcription_enabled: Some(true),
            ..Default::default()
        })?;
        archive.apply_settings_to_archive()?;
        assert_eq!(archive.recent()?[0].transcription_status, "pending");
        Ok(())
    }

    #[test]
    fn retention_update_prunes_idle_archive_and_bad_requests_are_atomic() -> Result<()> {
        let root = tempfile::tempdir()?;
        let archive = store(&root, MIB);
        let session = archive.start_session("test", "replay")?;
        let id = archive.save(session, "test", 100, 10, &[0; 640])?;
        archive.process_pending()?;
        assert!(archive.audio(id)?.is_some());
        let bad = SettingsUpdate {
            openai_api_key: Some("test key with space".into()),
            retention_mib: Some(0),
            ..Default::default()
        };
        assert!(archive.update_settings(bad).is_err());
        assert_eq!(archive.settings()?.retention_mib, 1);
        archive.update_settings(SettingsUpdate {
            retention_mib: Some(0),
            ..Default::default()
        })?;
        archive.process_pending()?;
        assert!(archive.audio(id)?.is_none());
        assert_eq!(archive.recent()?[0].status, "expired");
        Ok(())
    }
}
