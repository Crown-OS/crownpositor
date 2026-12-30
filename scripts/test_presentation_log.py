import unittest

from presentation_log import PresentationLog, gaps_ms, percentile

LOG = """commit 1 1000
callback 1 17000
presented 1 16000 0
commit 2 17100
discarded 2 33000
callback 2 34000
commit 3 34100
target 3 90000
callback 3 510"""


class PresentationLogTest(unittest.TestCase):
    def setUp(self):
        self.log = PresentationLog.parse(LOG)

    def test_an_incomplete_last_line_is_left_out(self):
        self.assertEqual(self.log.callbacks, {1: 17000, 2: 34000})
        self.assertEqual(self.log.targets, {3: 90000})

    def test_a_discarded_frame_is_answered(self):
        self.assertEqual(self.log.unanswered(0, 100000), [3])
        self.assertEqual(self.log.unanswered(0, 30000), [])

    def test_callbacks_are_counted_inside_the_window_only(self):
        self.assertEqual(self.log.callbacks_between(17000, 34000), [17000])

    def test_percentiles_and_gaps(self):
        self.assertEqual(gaps_ms([1000, 17000, 34000]), [16.0, 17.0])
        self.assertEqual(percentile([3, 1, 2], 0.5), 2)
        self.assertEqual(percentile([3, 1, 2], 0.95), 3)
        self.assertIsNone(percentile([], 0.5))


if __name__ == "__main__":
    unittest.main()
