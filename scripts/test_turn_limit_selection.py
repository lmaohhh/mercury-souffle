"""Synthetic CLI regressions. Never run Cargo or a test binary here."""
from contextlib import contextmanager, redirect_stderr, redirect_stdout
from io import StringIO
import sys
import unittest
from unittest.mock import patch

import check_turn_limit_selection as guard


FULL_105 = "provider::tests::response_turn_limit_accepts_the_full_observed_105_turn_variant"
EXACT = {
    "http-400": "provider::tests::response_turn_limit_matches_only_exact_http_400_messages",
    "full-105": FULL_105,
    "precommit": "provider::tests::turn_limit_recovery_is_responses_only_and_precommit",
    "one-send": "provider::tests::a_responses_turn_limit_http_400_is_not_retried_inside_the_provider",
}


def listing(names):
    return "".join(f"{name}: test\n" for name in names)


def summary(passed=1, filtered=1, *, failed=0, ignored=0, measured=0, status="ok"):
    return (f"test result: {status}. {passed} passed; {failed} failed; {ignored} ignored; "
            f"{measured} measured; {filtered} filtered out; finished in 0.01s\n")


class SelectionTests(unittest.TestCase):
    def invoke(self, key, replies, *, exits=(0, 0, 0), noise="warning on stderr"):
        commands = []
        out, err = StringIO(), StringIO()

        @contextmanager
        def start(argv, **options):
            self.assertIs(options["stdout"], guard.subprocess.PIPE)
            self.assertIsNone(options.get("stderr"))
            self.assertFalse(options.get("shell"))
            i = len(commands)
            commands.append(list(argv))

            class Child:
                @property
                def stdout(self):
                    for line in replies[i].splitlines(keepends=True):
                        print(noise, file=sys.stderr)
                        yield line

                def wait(self):
                    return exits[i]

            yield Child()

        with redirect_stdout(out), redirect_stderr(err), patch.object(guard.subprocess, "Popen", start):
            status = guard.main([key])
        return status, commands, out.getvalue(), err.getvalue()

    def test_original_six_commands_once_each_with_both_lists_and_interleaved_stderr(self):
        base = "cargo test --locked -p mercury-engine".split()
        terse = ["--list", "--format=terse"]
        cases = [("library", ["--lib"], guard.LIBRARY),
                 *((key, ["--lib"], (name,)) for key, name in EXACT.items()),
                 ("session", ["--test", "turn_limit_sync"], guard.SESSION)]
        for key, target, names in cases:
            with self.subTest(key=key):
                prefix = base + target
                selector = [EXACT[key], "--", "--exact"] if key in EXACT else ["turn_limit_sync_"]
                execution = prefix + selector
                selected = execution + ([] if key in EXACT else ["--"]) + terse
                unrelated = [] if key == "session" else ["other", "nested::other"]
                # Per-case pretty lines are deliberately unusable. Stderr is not evidence.
                result = "test spl... unrelated output\nit ... ok\n" + summary(len(names), len(unrelated))
                data = [listing([*names, *unrelated]), listing(reversed(names)), result]
                noise = "unexpected: test\n" + summary(0, ignored=1)
                status, commands, out, err = self.invoke(key, data, noise=noise)
                self.assertEqual(status, 0, err)
                self.assertEqual(commands, [prefix + ["--"] + terse, selected, execution])
                self.assertIn(noise, err)
                self.assertIn(result, out)
                self.assertIn(names[0] + ": test", out)

    def test_detached_family_or_single_missing_case_is_not_a_smaller_success(self):
        for stem in ("provider::", "context::"):
            remaining = [name for name in guard.LIBRARY if not name.startswith(stem)]
            self.assertTrue(remaining)
            self.assertLess(len(remaining), len(guard.LIBRARY))
            self.reject_list("library", remaining, remaining)
        self.reject_list("session", guard.SESSION[1:], guard.SESSION[1:])

    def reject_list(self, key, full, selected):
        data = [listing(full), listing(selected), summary(len(selected), len(full) - len(selected))]
        status, commands, _, _ = self.invoke(key, data)
        self.assertNotEqual(status, 0)
        self.assertLessEqual(len(commands), 2, "bad inventory must stop before execution")

    def test_stale_exact_and_empty_selections(self):
        self.reject_list("full-105", [FULL_105 + "_renamed"], [])
        self.reject_list("library", ["other"], [])
        self.reject_list("session", ["renamed"], [])
        for key, name in EXACT.items():
            self.reject_list(key, [name], [])

    def test_same_size_rename_unintended_and_hidden_matches(self):
        names = list(guard.SESSION)
        renamed = [*names[1:], names[0] + "_renamed"]
        extra = [*names, "nested::turn_limit_sync_unexpected"]
        self.reject_list("session", renamed, renamed)
        self.reject_list("session", extra, extra)
        self.reject_list("session", extra, names)
        self.reject_list("session", names, names[:-1])
        self.reject_list("session", names, renamed)
        self.reject_list("full-105", [FULL_105, "other"], [FULL_105, "other"])
        self.reject_list("full-105", ["other"], [FULL_105])

    def test_duplicate_and_malformed_inventory(self):
        for bad in (listing([FULL_105]), "another: benchmark\n", "truncated: tes\n"):
            for phase in (0, 1):
                with self.subTest(bad=bad, phase=phase):
                    data = [listing([FULL_105, "other"]), listing([FULL_105]), summary()]
                    data[phase] += bad
                    status, commands, _, _ = self.invoke("full-105", data)
                    self.assertNotEqual(status, 0)
                    self.assertLessEqual(len(commands), 2)

    def test_zero_ignored_failed_measured_wrong_counts_missing_or_ambiguous_summary(self):
        for result in (summary(0), summary(0, ignored=1), summary(ignored=1),
                       summary(0, failed=1, status="FAILED"), summary(failed=1),
                       summary(status="FAILED"), summary(measured=1), summary(2),
                       summary(filtered=0), summary(filtered=2), summary() * 2,
                       summary() + summary(0, ignored=1), "test result: ok. 1 passed;\n",
                       summary().replace("filtered out", "filtered out garbage"), ""):
            with self.subTest(result=result):
                data = [listing([FULL_105, "other"]), listing([FULL_105]), result]
                status, commands, _, _ = self.invoke("full-105", data, noise=summary())
                self.assertNotEqual(status, 0)
                self.assertEqual(len(commands), 3)

    def test_complete_inventory_does_not_excuse_partial_run(self):
        n = len(guard.LIBRARY)
        for result in (summary(n - 1, 0), summary(n - 1, 0, ignored=1), summary(n, 1)):
            data = [listing(guard.LIBRARY), listing(guard.LIBRARY), result]
            status, commands, _, _ = self.invoke("library", data)
            self.assertNotEqual(status, 0)
            self.assertEqual(len(commands), 3)

    def test_neither_list_nor_execution_failure_is_masked_by_good_stdout(self):
        for failed in range(3):
            with self.subTest(phase=failed):
                data = [listing([FULL_105, "other"]), listing([FULL_105]), summary()]
                exits = [0, 0, 0]
                exits[failed] = 101
                status, commands, out, _ = self.invoke("full-105", data, exits=exits)
                self.assertEqual(status, 101)
                self.assertEqual(len(commands), failed + 1)
                if failed == 2:
                    self.assertIn(summary(), out)

    def test_unknown_key_cannot_launch_a_command(self):
        status, commands, _, _ = self.invoke("turn_limit_sync_typo", [])
        self.assertNotEqual(status, 0)
        self.assertEqual(commands, [])


if __name__ == "__main__":
    unittest.main()
