# Recording archive

Each run opens a private data directory, takes an exclusive file lock, and creates a capture session. SQLite keeps the profile and source for each session. Every clip has a stable numeric ID, channel, frequency, timestamp, sample count and session. Files use these IDs so changes to channel labels or profile names do not invalidate playback links.

The capture worker writes mono signed 16-bit PCM at 16 kHz to a temporary WAV, flushes it to disk, and atomically publishes it. SQLite records the expected sample count before the write. On restart A16T checks the WAV header and length, promotes completed temporary files, and resumes queued work. A partial recording stays visible as incomplete with no playable file. An instance pointed at an archive that is already in use exits.

The archive worker defaults to balanced Ogg Opus at a target 20 kbit/s in voice mode. Settings also offers compact Opus at 12 kbit/s, high-quality Opus at 32 kbit/s, and lossless 16 kHz mono 16-bit PCM in WAV. A clip records its quality choice at capture time. Changing the choice affects future captures. Existing audio keeps its original encoding. Playback is available from the original WAV while encoding is pending. Debug WAV retention keeps the original alongside Opus. If encoding fails the original remains playable, the error appears in clip metadata, and restarting A16T retries the encode. Capture continues independently of the worker.

When receiver input ends, A16T waits for the recording writer to save any final clips. A Watchboard stop or profile switch lets the archive worker finish its current job and leaves remaining queued WAVs playable and ready to resume at startup. A finite `--once` run waits for all queued archive jobs before it exits.

## Recording folder and usage

Settings shows how many recordings are retained, their total audio duration, and their combined file size across capture sessions. A queued recording counts once its WAV has been published. After encoding, the size includes the Opus file and any original WAV kept for debugging or transcription retries. Expired recordings keep their Timeline entries and drop out of these totals. SQLite metadata and in-progress temporary files use additional disk space.

The archive keeps all audio in one directory, initially `clips/` in the data directory. Changing the recording folder moves the complete retained archive and directs future captures to the new folder. The database, settings, and recording IDs stay in place. Upgrading a split archive gathers its existing audio in its selected directory before the receiver opens it.

A move links files on the same filesystem and copies them across filesystems. The archive worker waits during the move while live capture can continue writing to the current folder. A short lock takes in the last published files and commits the new directory. A move journal lets A16T clean up an interrupted attempt using whichever directory was committed. Keep all source and destination volumes mounted until the move completes. A move across disks needs temporary space for the full archive on the destination.

Enter an absolute path on the receiver. A16T can create the final folder under an existing writable parent. To select an existing folder, use an empty private directory owned by the A16T service account (mode `0700` on Unix), or a folder previously selected by this archive. A16T writes a private archive marker there to recognize the volume and prevent overlapping recording IDs from overwriting another archive's files.

For an external disk, mount it first and grant the service account access. A systemd service using `ProtectSystem=strict` also needs the mounted recording location in its `ReadWritePaths` configuration. Keep the volume mounted while recording there. If it becomes unavailable, new captures to that destination report a recording error. Reconnecting the same folder restores access to previously saved clips.

## Transcription

Transcription is off by default. Use Watchboard Settings to enter an OpenAI API key and enable transcription for newly recorded clips. The application also accepts these launch defaults.

| Provider | Configuration |
| --- | --- |
| None | Set `A16T_TRANSCRIPTION_PROVIDER=none` to explicitly disable transcription. |
| Local | Set `A16T_WHISPER_MODEL` to a local whisper.cpp model file. A16T selects the local provider when this variable is set. The executable defaults to `whisper-cli` on PATH. Override with `A16T_WHISPER_BIN`. |
| OpenAI | Set `A16T_TRANSCRIPTION_PROVIDER=openai` and supply `A16T_OPENAI_API_KEY` or `OPENAI_API_KEY` in the environment. The model defaults to `gpt-4o-transcribe` and can be selected with `A16T_OPENAI_MODEL`. The host needs curl. This provider can incur charges. |

Both providers receive the completed original WAV. The cloud provider limits each file to 25 MB, uses a fixed HTTPS endpoint, and passes authorization to curl through standard input. Settings overrides are saved atomically in `watchboard-settings.json` in the private data directory. On Unix the file is readable only by the service account. It includes a key entered through Settings. The API returns only whether a key is configured. An empty key field keeps the existing key. A saved key takes precedence over the environment. A launch-configured local provider resumes when enabled unless the operator supplies an OpenAI key. A queued job records its provider and model at capture time. If the provider changes, the job pauses until the original provider is enabled again. A request already in flight can finish. Clips captured while transcription was disabled retain that status.

A16T commits a marker before issuing any cloud request. An interruption before the response is committed, including one after the provider has received the audio, leaves the request `uncertain`. Review the provider's records before deciding whether another request is appropriate. The application makes one automatic submission per job. Successful transcripts remain in SQLite.

## Retention

Encoding preserves the original WAV for paused, failed, or uncertain transcription jobs. Debug mode also preserves originals for successful or disabled transcription. The initial budget comes from `--budget-mib`. Changing the limit in Settings persists a new value in MiB (1,048,576 bytes) for this archive across profile changes and restarts. The worker applies the limit even when no new clip arrives. Lowering the limit can expire existing audio. The byte budget covers all archived audio, including these originals and failed encodes. When expiration reaches a clip, its audio files are removed. Its history, transcript, and transcription outcome remain in SQLite. Expiration proceeds oldest first by capture time; a zero-byte budget expires all completed clip audio. A16T records expiration before deleting files so an interrupted cleanup finishes at next startup.

Queued recordings, SQLite metadata, and temporary encoding files need additional working space. Keep the private data directory outside source control.

The estimates in Settings show how much recorded audio fits at the entered limit for each format. They use the target bitrate, a per-clip header allowance, and the average retained clip length. An empty archive uses a ten-second clip. Variable bitrate and extra WAVs kept for debugging or transcription can change actual usage.
