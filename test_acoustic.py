"""Offline timing regressions. No playback or microphone access."""
import unittest
import numpy as np
import acoustic_check as ac

class Marker(unittest.TestCase):
    def setUp(self):
        self.signal = np.random.default_rng(11).normal(0, .001, 34 * ac.RATE)
        self.expected = 32 * ac.RATE
        self.signal[ac.RATE:2*ac.RATE] += ac.marker

    def test_loud_decoy_is_ignored(self):
        j = self.expected + 3400
        self.signal[j:j+ac.RATE] += ac.marker * .05
        self.assertEqual(ac.match_mic(self.signal, ac.marker, self.expected)[0], j)

    def test_decoy_alone_is_rejected(self):
        with self.assertRaises(RuntimeError):
            ac.match_mic(self.signal, ac.marker, self.expected)

    def test_split_marker_is_rejected(self):
        j, h = self.expected, ac.RATE // 2
        self.signal[j:j+h] += ac.marker[:h]
        self.signal[j+h+4000:j+2*h+4000] += ac.marker[h:]
        with self.assertRaises(RuntimeError):
            ac.match_mic(self.signal, ac.marker, self.expected)

if __name__ == '__main__':
    unittest.main()
