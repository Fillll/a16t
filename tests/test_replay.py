"""Run with `python3 tests/test_replay.py` after `cargo build`. Requires ffmpeg."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target" / "debug" / ("a16t.exe" if os.name == "nt" else "a16t")
HTTP = build_opener(ProxyHandler({}))


@contextmanager
def run_receiver(archive, profile="eastbay-marine"):
    log_path = archive / "receiver.log"
    with log_path.open("w") as log:
        process = subprocess.Popen(
            [str(BINARY), "--mode", "replay", "--bind", "127.0.0.1:0",
             "--python", sys.executable, "--data-dir", str(archive),
             "--profile", str(ROOT / "profiles" / (profile + ".json"))],
            cwd=ROOT, env={**os.environ, "A16T_TRANSCRIPTION_PROVIDER": "none"},
            stdout=log, stderr=log,
        )
        try:
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and process.poll() is None:
                match = re.search(r"Watchboard (http://127\.0\.0\.1:\d+)", log_path.read_text())
                if match:
                    yield match[1]
                    return
                time.sleep(.05)
            raise AssertionError("Receiver failed to start:\n" + log_path.read_text())
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise


def fetch_state(base):
    with HTTP.open(base + "/api/state", timeout=4) as response:
        return json.load(response)


class ReplayTest(unittest.TestCase):
    def test_settings_http_and_restart(self):
        with tempfile.TemporaryDirectory() as scratch:
            archive = Path(scratch)
            destination = str(archive.resolve() / "second-folder")
            with run_receiver(archive) as base:
                url = base + "/api/settings"
                with HTTP.open(url, timeout=4) as response:
                    settings = json.load(response)
                    self.assertTrue(settings["settings_editable"])
                    self.assertFalse(settings["transcription_enabled"])
                self.assertEqual(settings["audio_format"], "opus_balanced")
                self.assertEqual(
                    [choice["bitrate"] for choice in settings["audio_formats"]],
                    [12_000, 20_000, 32_000, 256_000],
                )
                with HTTP.open(base, timeout=4) as response:
                    self.assertEqual(response.headers["Cache-Control"], "no-cache")
                    html = response.read().decode()
                asset = re.search(r'src="(app[.]js[?]v=[0-9a-f]+)"', html)
                self.assertIsNotNone(asset)
                with HTTP.open(base + "/" + asset[1], timeout=4) as response:
                    self.assertIn(b"settingsVisible", response.read())
                key = "synthetic-test-key"
                body = json.dumps({"openai_api_key": key, "recording_directory": destination,
                                   "retention_mib": 32, "audio_format": "opus_high"}).encode()
                headers = {"Content-Type": "application/json", "Origin": base}
                request = Request(url, data=body, headers=headers, method="PUT")
                with HTTP.open(request, timeout=4) as response:
                    settings = json.load(response)
                    self.assertTrue(settings["openai_key_configured"])
                    self.assertNotIn(key, json.dumps(settings))
                    self.assertEqual(settings["recording_directory"], destination)
                denied = Request(url, data=b'{"retention_mib":0}', method="PUT",
                                 headers={**headers, "Origin": "http://other.invalid"})
                with self.assertRaises(HTTPError) as error:
                    HTTP.open(denied, timeout=4)
                self.assertEqual(error.exception.code, 403)
            with run_receiver(archive) as base:
                with HTTP.open(base + "/api/settings", timeout=4) as response:
                    settings = json.load(response)
                    self.assertEqual(settings["retention_mib"], 32)
                    self.assertEqual(settings["audio_format"], "opus_high")
                    self.assertEqual(settings["recording_directory"], destination)
                    self.assertTrue(settings["openai_key_configured"])
                    self.assertFalse(settings["transcription_enabled"])

    def test_receiver_watchboard_and_archive(self):
        self.assertTrue(BINARY.is_file(), "Build the application first with cargo build.")
        with tempfile.TemporaryDirectory() as scratch:
            archive = Path(scratch)
            with run_receiver(archive) as base:
                first = fetch_state(base)
                self.assertEqual(first["source"], "replay")
                self.assertEqual(first["profile"], "eastbay-marine")
                channel = first["channels"][0]

                with HTTP.open(base + "/events", timeout=5) as stream:
                    fields = {}
                    self.assertEqual(stream.headers.get_content_type(), "text/event-stream")
                    for line in stream:
                        if not line.strip() and fields:
                            break
                        if b":" in line:
                            key, value = line.rstrip().split(b":", 1)
                            fields[key] = value.strip()
                    self.assertEqual(fields[b"event"], b"state")
                    self.assertEqual(json.loads(fields[b"data"])["profile"], first["profile"])

                with HTTP.open(base + "/api/listen/" + channel["id"], timeout=5) as audio:
                    self.assertEqual(audio.headers.get_content_type(), "audio/wav")
                    header = audio.read(44)
                    self.assertEqual(header[:4], b"RIFF")
                    self.assertEqual(header[8:16], b"WAVEfmt ")
                    self.assertEqual(struct.unpack_from("<HHI", header, 20), (1, 1, 16_000))
                    self.assertEqual(struct.unpack_from("<H", header, 34)[0], 16)
                    self.assertEqual(header[36:40], b"data")
                    for _ in range(80):
                        block = audio.read(2048)
                        if any(block):
                            break
                    else:
                        self.fail("The live monitor never received the replay signal.")

                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    state = fetch_state(base)
                    if state["receiver"] == "finished" and state["clips"] and state["clips"][0]["status"] == "ready":
                        break
                    time.sleep(.1)
                else:
                    self.fail("Replay did not archive the clip: " + repr(state))
                self.assertEqual(len(state["clips"]), 1, "The isolated click must not create a clip.")
                clip = state["clips"][0]
                self.assertEqual(clip["channel"], channel["id"])
                self.assertEqual(clip["frequency_hz"], channel["frequency_hz"])
                self.assertEqual(clip["profile"], first["profile"])
                self.assertEqual(clip["source"], "replay")
                self.assertGreater(clip["session_id"], 0)
                self.assertEqual(clip["transcription_status"], "disabled")
                self.assertEqual(state["dropped_clips"], 0)
                with HTTP.open(base + "/api/timeline", timeout=4) as response:
                    timeline = json.load(response)
                self.assertEqual(timeline["end_ms"] - timeline["start_ms"], 3_600_000)
                self.assertEqual((timeline["profile"], timeline["source"]), (first["profile"], "replay"))
                self.assertEqual(len(timeline["transmissions"]), 1)
                self.assertEqual(timeline["earliest_ms"], clip["start_ms"])
                event = timeline["transmissions"][0]
                self.assertEqual(channel["default_kind"], "port")
                self.assertEqual((event["kind"], event["kind_source"], event["preview"]),
                                 ("port", "channel", None))
                self.assertEqual(event["id"], clip["id"])
                self.assertEqual(event["channel"], clip["channel"])
                self.assertEqual(event["start_ms"], clip["start_ms"])
                self.assertAlmostEqual(event["end_ms"] - event["start_ms"], clip["duration_ms"], delta=1)
                self.assertEqual(event["status"], "ready")
                for row in state["channels"]:
                    self.assertIsNotNone(row["last_sample_ms"])
                    self.assertEqual(row["dropped_samples"], 0)
                    self.assertIsNone(row["active_started_ms"])
                    if row["id"] == clip["channel"]:
                        self.assertIsNotNone(row["last_active_ms"])
                    else:
                        self.assertIsNone(row["last_active_ms"])
                clip_path = "/api/clips/" + str(clip["id"]) + "/audio"
                with HTTP.open(base + clip_path, timeout=4) as response:
                    self.assertEqual(response.headers.get_content_type(), "audio/ogg")
                    opus = response.read()
                self.assertTrue(opus.startswith(b"OggS"))
                self.assertIn(b"OpusHead", opus)
                decoded = subprocess.run(
                    ["ffmpeg", "-nostdin", "-v", "error", "-i", "pipe:0", "-f", "s16le",
                     "-ac", "1", "-ar", "16000", "pipe:1"],
                    input=opus, capture_output=True, check=True, timeout=10,
                ).stdout
                self.assertTrue(any(decoded))
                self.assertAlmostEqual(len(decoded) / 32, clip["duration_ms"], delta=2)

            with run_receiver(archive, "marine-vhf") as base:
                # The second synthetic session starts with silence. The completed clip
                # is on a channel shared by both profiles and can be played immediately.
                state = fetch_state(base)
                self.assertEqual(len(state["channels"]), 48)
                self.assertEqual(state["clips"], [clip])
                self.assertEqual(
                    {row["id"]: row["last_active_ms"] for row in state["channels"]
                     if row["last_active_ms"] is not None},
                    {event["channel"]: event["end_ms"]},
                )
                with HTTP.open(base + "/api/timeline", timeout=4) as response:
                    self.assertEqual(json.load(response)["transmissions"], [event])
                with HTTP.open(base + clip_path, timeout=4) as response:
                    self.assertEqual(response.read(), opus)

                # Transcription is asynchronous. The same mark acquires its new
                # type and a bounded preview after the transcript is committed.
                text = "PAN-PAN, all stations. " + "Écho " * 40
                with sqlite3.connect(archive / "archive.sqlite3") as db:
                    db.execute("UPDATE clips SET transcript=?, transcription_status='complete' WHERE id=?",
                               (text, clip["id"]))
                with HTTP.open(base + "/api/timeline", timeout=4) as response:
                    updated = json.load(response)["transmissions"][0]
                self.assertEqual((updated["id"], updated["kind"], updated["kind_source"]),
                                 (clip["id"], "urgency", "transcript"))
                self.assertEqual(updated["preview"], text[:120] + "…")
                self.assertNotIn("transcript", updated)

                with sqlite3.connect(archive / "archive.sqlite3") as db:
                    older_id = db.execute(
                        """INSERT INTO clips(session_id, channel, frequency_hz, start_ms,
                                             samples, status, keep_wav, provider, model, transcription_status)
                           SELECT session_id, channel, frequency_hz, start_ms - 7200000,
                                  samples, 'expired', 0, 'none', '', 'disabled'
                           FROM clips WHERE id=?""",
                        (clip["id"],),
                    ).lastrowid
                history_path = "/api/channels/" + channel["id"] + "/history"
                with HTTP.open(base + history_path, timeout=4) as response:
                    self.assertEqual(response.headers["Cache-Control"], "no-store")
                    detail = json.load(response)
                self.assertEqual((detail["previous_id"], detail["next_id"]), (older_id, None))
                self.assertEqual(detail["clip"]["transcript"], text)
                self.assertEqual(detail["clip"]["kind"], "urgency")
                self.assertEqual(detail["clip"]["transcription_status"], "complete")
                self.assertNotIn("window", detail)
                with HTTP.open(base + history_path + f"?id={older_id}", timeout=4) as response:
                    older = json.load(response)
                self.assertEqual((older["previous_id"], older["next_id"]), (None, clip["id"]))
                self.assertEqual(older["clip"]["status"], "expired")
                self.assertEqual(older["clip"]["start_ms"], clip["start_ms"] - 7200000)
                with HTTP.open(base + history_path + "?window=true", timeout=4) as response:
                    latest_window = json.load(response)
                window = latest_window.pop("window")
                self.assertEqual(latest_window, detail)
                self.assertEqual((window["older_id"], window["newer_id"]), (None, None))
                self.assertEqual([item["id"] for item in window["items"]], [older_id, clip["id"]])
                self.assertEqual(window["items"][1], updated)
                with HTTP.open(base + history_path + f"?id={older_id}&window=true", timeout=4) as response:
                    anchored_window = json.load(response)
                self.assertEqual(anchored_window.pop("window"), window)
                self.assertEqual(anchored_window, older)

                old_start_ms = older["clip"]["start_ms"]
                historical_end_ms = old_start_ms + 600_000
                with HTTP.open(base + f"/api/timeline?end_ms={historical_end_ms}", timeout=4) as response:
                    historical = json.load(response)
                self.assertEqual((historical["start_ms"], historical["end_ms"]),
                                 (historical_end_ms - 3_600_000, historical_end_ms))
                self.assertEqual(historical["earliest_ms"], old_start_ms)
                self.assertEqual(historical["transmissions"], [window["items"][0]])

                future_end_ms = int(time.time() * 1000) + 60_000
                with HTTP.open(base + f"/api/timeline?end_ms={future_end_ms}", timeout=4) as response:
                    clamped = json.load(response)
                self.assertLess(clamped["end_ms"], future_end_ms)
                self.assertEqual(clamped["transmissions"], [updated])

                empty_channel = next(ch["id"] for ch in state["channels"]
                                     if ch["id"] != channel["id"] and ch["id"] != "marine-16")
                empty_path = "/api/channels/" + empty_channel + "/history"
                with HTTP.open(base + empty_path, timeout=4) as response:
                    self.assertEqual(json.load(response),
                                     {"clip": None, "previous_id": None, "next_id": None})
                with HTTP.open(base + empty_path + "?window=true", timeout=4) as response:
                    self.assertEqual(json.load(response), {
                        "clip": None, "previous_id": None, "next_id": None,
                        "window": {"items": [], "older_id": None, "newer_id": None},
                    })
                with self.assertRaises(HTTPError) as wrong_channel:
                    HTTP.open(base + empty_path + f"?id={clip['id']}", timeout=4)
                self.assertEqual(wrong_channel.exception.code, 404)

            with run_receiver(archive, "noaa-weather") as base:
                with HTTP.open(base + "/api/timeline", timeout=4) as response:
                    weather = json.load(response)
                self.assertEqual(weather["transmissions"], [])
                self.assertIsNone(weather["earliest_ms"])


if __name__ == "__main__":
    unittest.main()
