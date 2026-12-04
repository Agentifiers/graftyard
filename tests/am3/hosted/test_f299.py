#!/usr/bin/env python3
"""f299.py pairs an Unread pointer read with the next alarm that starts within POINTER_TTL after the read ends, not
with an alarm that holds the read (fh7's two slow reads ended after their alarms by the two scripts' stamps), and
excludes a read whose alarm can arm no re-arm: the task's last, or one that ended on an error. The fh6 and fh7 rows'
saved events give their judged verdicts. No network.

    python3 tests/am3/hosted/test_f299.py
"""
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import f299  # noqa: E402

RAW = os.path.join(HERE, "..", "raw")


def verdicts(alarms, reads, finals=(), errors=()):
    return [r["f299"] for r in f299.judge(alarms, reads, finals, errors)[0]]


class Judge(unittest.TestCase):
    def test_a_read_that_ends_after_its_alarm_pairs_with_the_next_alarm_that_starts(self):
        # fh7's second read: its alarm ran 34,578-35,660 and the read's end is stamped 37,750; the next alarm at 40,629.
        alarms = [(10_000, 34_535), (34_578, 35_660), (40_629, 41_348)]
        self.assertEqual(verdicts(alarms, [(37_750, 3_320, 200)]), ["PASS"])

    def test_the_next_alarm_past_pointer_ttl_and_slack_fails(self):
        alarms = [(0, 10_000), (16_001, 16_500)]
        self.assertEqual(verdicts(alarms, [(10_000, 2_500, 200)]), ["FAIL"])
        self.assertEqual(verdicts([(0, 10_000), (16_000, 16_500)], [(10_000, 2_500, 200)]), ["PASS"])
        # No alarm after the read at all.
        self.assertEqual(verdicts([(0, 10_000)], [(9_000, 2_500, 200)]), ["FAIL"])

    def test_a_long_alarm_may_run_past_the_reads_ttl_and_rearm_as_it_ends(self):
        # fh5's shape: a read at 2,840 inside a 27,955 ms alarm; next_alarm is due at once, so as the alarm ends.
        alarms = [(0, 27_955), (28_200, 29_000)]
        self.assertEqual(verdicts(alarms, [(2_840, 2_840, 200)]), ["PASS"])
        self.assertEqual(verdicts([(0, 27_955), (29_000, 29_500)], [(2_840, 2_840, 200)]), ["FAIL"])

    def test_only_unread_reads_are_judged(self):
        alarms = [(0, 1_000), (31_000, 31_500)]
        self.assertEqual(verdicts(alarms, [(900, 600, 200), (950, 2_000, 200)]), [])
        self.assertEqual(verdicts(alarms, [(900, 600, 500)]), ["FAIL"])

    def test_a_last_or_failed_alarm_is_excluded_not_judged(self):
        alarms = [(0, 10_000), (40_000, 40_500)]
        self.assertTrue(verdicts(alarms, [(5_000, 2_500, 200)], finals=[9_000])[0].startswith("excluded"))
        self.assertTrue(verdicts(alarms, [(5_000, 2_500, 200)], errors=[10_000])[0].startswith("excluded"))
        # A read stamped after the end of the task's last alarm is still that alarm's (fh7's stamps): excluded, though
        # no alarm holds its end and none follows.
        self.assertTrue(verdicts([(0, 7_000)], [(9_000, 3_000, 200)], finals=[6_000])[0].startswith("excluded"))
        # A final line in another alarm excludes nothing.
        self.assertEqual(verdicts(alarms, [(5_000, 2_500, 200)], finals=[40_100]), ["FAIL"])

    def test_the_fh6_and_fh7_rows(self):
        import json
        got = {}
        for tag in ("fh6", "fh7"):
            d = json.load(open(os.path.join(RAW, f"fork-{tag}", "f299-events.json")))
            got[tag] = f299.judge(d["alarms"], d["reads"], d["finals"], d["errors"])[1]
        self.assertEqual({k: got["fh6"][k] for k in ("PASS", "FAIL", "excluded")}, {"PASS": 1, "FAIL": 0, "excluded": 1})
        self.assertEqual({k: got["fh7"][k] for k in ("PASS", "FAIL", "excluded")}, {"PASS": 2, "FAIL": 0, "excluded": 1})


if __name__ == "__main__":
    unittest.main()
