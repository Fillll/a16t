"""Shared narrow-FM audio processing for synchronized filter-bank channels."""

import math

from gnuradio import filter, gr
import numpy as np
from scipy.signal import lfilter

from receiver import RATE


class NfmBankSink(gr.sync_block):
    def __init__(self, channels, writer, channel_rate, squelch_db, alpha, audio_pass, audio_stop):
        super().__init__(name="marine-audio", in_sig=[np.complex64] * channels, out_sig=None)
        self.writer = writer
        self.decimation = channel_rate // RATE
        self.squelch_power = 10 ** (squelch_db / 10)
        self.fm_gain = channel_rate / (2 * math.pi * 5_000)
        self.last_iq = np.zeros(channels, dtype=np.complex64)

        self.power_b = np.array([alpha], dtype=np.float32)
        self.power_a = np.array([1, alpha - 1], dtype=np.float32)
        self.power_state = np.zeros((channels, 1), dtype=np.float32)

        # Bilinear form of the same 75 microsecond deemphasis used by GNU Radio.
        corner = math.tan(1 / (2 * channel_rate * 75e-6))
        gain = corner / (1 + corner)
        self.deemph_b = np.array([gain, gain], dtype=np.float32)
        self.deemph_a = np.array([1, (corner - 1) / (corner + 1)], dtype=np.float32)
        self.deemph_state = np.zeros((channels, 1), dtype=np.float32)

        self.audio_taps = np.asarray(filter.optfir.low_pass(
            1.0, channel_rate, audio_pass, audio_stop, 0.1, 60), dtype=np.float32)
        self.audio_state = np.zeros((channels, len(self.audio_taps) - 1), dtype=np.float32)

        # Equivalent FIR for the long-form, length-32 DC blocker. Subtract four
        # cascaded moving averages from the input delayed by their group delay.
        average = np.full(32, 1 / 32, dtype=np.float32)
        twice = np.convolve(average, average)
        self.dc_taps = -np.convolve(twice, twice)
        self.dc_taps[len(self.dc_taps) // 2] += 1
        self.dc_state = np.zeros((channels, len(self.dc_taps) - 1), dtype=np.float32)
        self.unity = np.ones(1, dtype=np.float32)

    def work(self, input_items, output_items):
        iq = np.stack(input_items)
        power = iq.real ** 2 + iq.imag ** 2
        power, self.power_state = lfilter(self.power_b, self.power_a, power, zi=self.power_state)
        iq[power < self.squelch_power] = 0

        phase_diff = np.empty_like(iq)
        phase_diff[:, 0] = iq[:, 0] * self.last_iq.conj()
        phase_diff[:, 1:] = iq[:, 1:] * iq[:, :-1].conj()
        self.last_iq = iq[:, -1].copy()
        fm = np.angle(phase_diff) * self.fm_gain
        # Match the discriminator's zero output when the squelch is closed.
        fm[phase_diff == 0] = 0

        audio, self.deemph_state = lfilter(self.deemph_b, self.deemph_a, fm, zi=self.deemph_state)
        audio, self.audio_state = lfilter(self.audio_taps, self.unity, audio, zi=self.audio_state)
        audio, self.dc_state = lfilter(
            self.dc_taps, self.unity, audio[:, ::self.decimation], zi=self.dc_state)
        pcm = (np.clip(audio, -1.0, 1.0) * 32767).astype("<i2")
        for index, channel in enumerate(pcm):
            self.writer.write(index, channel.tobytes())
        return iq.shape[1]
