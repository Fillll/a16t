# Watchboard

The Watchboard, Timeline and Settings share a compact header. Click the active profile to see all installed profiles. A managed receiver can switch to another profile from the list, with a brief pause while the receiver retunes. A standalone receiver selects its profile at startup. Click the connection status to see the server hostname and IP, receiver device, browser and server endpoints, and update transport where available. The browser fetches an initial snapshot from `/api/state`, listens to `/events`, and polls the state endpoint when the stream is unavailable. Recording continues in the receiver when the page closes.

Click the clock to choose UTC, the browser's local time, or Pacific time. This sets the displayed time across all three screens and persists in the browser. The first visit defaults to UTC.

Open the gear beside the clock to reach Settings, or bookmark `/#settings`. The usage panel counts retained recordings across profiles and shows their combined audio size. Use **Transcribe new recordings** to opt in, enter an OpenAI API key if needed, and choose **Save changes**. A configured key can be reused or replaced. Clips captured with transcription off display that status in their recording details.

The storage controls set the receiver's folder for future audio and the archive size limit in MiB. Lowering the limit below current usage can permanently expire the oldest audio. The screen asks for confirmation before saving such a reduction. The archive keeps expired clips' history and transcripts. [Recording storage and retention](storage.md)

Settings accepts edits from the receiver's local dashboard, including an SSH-forwarded connection, or an authenticated HTTPS proxy configured by the operator. A shared LAN view can display settings and usage with a link to the operator's editor.

The Watchboard puts active channels at the top, with the newest activation first. Idle channels follow in order of their last activity. The State column shows how long ago a channel was active or **Never** if it has no known activity. Ties use the profile's channel order, with Marine VHF in channel-number order. Archive history for the same source, channel and frequency supplies activity after a restart or profile switch.

Choose **Timeline** in the header to see the last 60 minutes. Grab the time ruler and drag it to the right to see earlier activity. Drag back toward the left or choose **Back to now** to return to live. With the ruler focused, Left and Right move 15 minutes and Home returns to live. Every channel in the running profile has a row. The 48-channel Marine VHF profile appears in channel-number order, and other profiles follow their configured order. Channel 16's label is red in both views. The same time scale applies to every timeline row so overlapping marks show simultaneous activity. Open `/#timeline` to go directly to this view.

Each channel has a thin line. A colored drop marks a transmission, with a minimum visible width for short calls. Hover over a drop or focus it with the keyboard for its type, channel, time, duration and a short transcript excerpt when available.

Click a channel row to open its newest recording. The panel lists the channel's transmissions newest first, and scrolling down loads older recordings from the archive. Select a drop to jump to that recording and see its audio and full transcript in the list. On a narrow screen the panel appears below the plot. **Previous** selects the next older clip and **Next** selects the next newer one. The selected time stays above the list and clicking it jumps back to that clip. Browsing in the time plot keeps the same recording selected. Expired recordings keep their time and transcript. A selected live drop shows its receiving status until the recording is saved.

The legend identifies distress (MAYDAY), urgency (PAN-PAN), safety (SÉCURITÉ), port communications and other traffic. A completed transcript can identify an explicit priority call or port communication. When the words do not identify a type, the view uses the channel's configured purpose where available. The details show which source supplied the label. Mixed-use channels such as 16 stay unclassified without supporting words.

A live drop appears once the detector confirms activity. Its extent grows with received audio. A saved interval includes the recording's pre-roll and hang time. An empty line means the archive has no detection in the displayed hour, which can also happen while the receiver was offline.

Select a channel to inspect its latest audio level, detection threshold, last sample and adapter gap sample count. The gap count measures missing samples between consecutive frame indices from the GNU Radio adapter. The adapter does not expose upstream USB overrun counts. The horizontal meter shows decoded audio on a scale of −80 to 0 dBFS. Its vertical marker is the threshold. A gap longer than five seconds changes the row to **Stale**. **Waiting** indicates that the channel has not delivered a sample. For profiles with more than ten channels, type a channel name, identifier or frequency in the search field.

**Listen live** reads the selected channel’s 16 kHz mono PCM stream. Web Audio schedules arriving samples for low-latency playback. The activity detector controls recording independently of listening. Playing a saved clip stops live listening, and selecting a different channel ends the previous stream. A clip retains the profile and acquisition source recorded at capture. The selected recording shows its start time, frequency, source, transcript, and audio player.

The Watchboard header, browser tab, and repository README share the [A16T mark](../web/a16t-mark.svg). Its longer teal center bar represents an active channel. The SVG uses a 16-pixel grid and adapts to light and dark backgrounds.

The Rust executable serves embedded HTML, CSS, JavaScript, and the logo. System fonts and local assets keep the interface available offline.
