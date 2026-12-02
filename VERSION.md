# Version history

## Unreleased

Profile switches save final recordings even when many channels finish together. Queued recordings stay playable while encoding and transcription resume after the switch.

The Watchboard puts newly active channels first, followed by idle channels ordered by how recently they were active. Idle rows show the elapsed time or Never.

The compact shared header opens the installed profile picker, connection details, and a choice of UTC, local or Pacific time.

Drag the Timeline ruler to browse earlier hours, then choose Back to now to return live. Click anywhere on a channel row to open its archive newest first. Click a transmission to highlight it and show its audio and full transcript inline.

The Marine VHF Timeline shows Channel 16 between 15 and 17, with a red label also used in the Watchboard.

New airband profiles cover SFO Tower and Oakland North Tower together, and ground control at both airports. The Oakland airband profile adds the published 124.900 MHz tower frequency and corrects the 125.350 MHz approach label to East.

The Watchboard now includes a rolling one-hour timeline for every channel in the active profile, with live activity and playback of archived transmissions.

The compact timeline uses a thin line for each channel and colored drops for transmission types. Hover or keyboard focus reveals the call details and transcript preview. Priority types come from recognized signals in the transcript, and routine channel-based labels identify their source.

The full Marine VHF profile processes all 48 channels simultaneously with a lower intermediate sample rate and batched GNU Radio scheduling for continuous reception.

## 0.1.0

First public implementation. Rust detects and archives transmissions from a Python GNU Radio receiver, with repeatable replay, live listening, AM and narrow-FM reception, session provenance, and an independent browser Watchboard. The normal archive uses compact Opus, supports optional clip transcription, and recovers interrupted local work.
