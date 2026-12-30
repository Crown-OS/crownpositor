import unittest
from unittest.mock import Mock

from nested_session import Usage, wait_for


class NestedSessionTest(unittest.TestCase):
    def test_a_failed_probe_stops_the_wait(self):
        probe = Mock(args=["probe"], returncode=7)
        probe.poll.return_value = 7
        with self.assertRaisesRegex(RuntimeError, "probe exited with 7"):
            wait_for(lambda: False, [probe], seconds=0)

    def test_the_deadline_applies_even_if_the_probe_is_running(self):
        with self.assertRaises(TimeoutError):
            wait_for(lambda: False, [], seconds=0, interval=0)

    def test_measurements_exclude_startup(self):
        before = Usage(at=4, cpu_ms=500, voluntary_switches=10, host_frames=8)
        after = Usage(at=6, cpu_ms=700, voluntary_switches=16, host_frames=12)
        self.assertEqual(
            after.since(before),
            {
                "cpu_percent": 10.0,
                "voluntary_switches_per_second": 3.0,
                "host_frames": 4,
                "host_frames_per_second": 2.0,
            },
        )
