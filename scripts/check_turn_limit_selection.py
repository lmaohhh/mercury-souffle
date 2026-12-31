"""Check one pinned turn-limit selection and run its original Cargo command once."""
import re
import subprocess
import sys


LIBRARY = (
    "context::active::tests::turn_limit_sync_phased_prior_answer_allows_refit",
    "context::active::tests::turn_limit_sync_counts_supported_text_and_call_rows_once",
    "context::active::tests::turn_limit_sync_ignores_empty_non_text_and_metadata_rows",
    "context::active::tests::turn_limit_sync_refit_preserves_the_current_user_and_tool_sidecars",
    "context::active::tests::turn_limit_sync_rejects_phased_no_progress_after_the_full_join",
    "context::active::tests::turn_limit_sync_rejects_a_misaligned_phased_current_tail",
    "provider::tests::turn_limit_sync::turn_limit_sync_commandcode_exact_forms_skip_catalog_and_alternate_wire",
    "provider::tests::turn_limit_sync::turn_limit_sync_commandcode_api_error_forms_skip_same_body_retry",
    "provider::tests::turn_limit_sync::turn_limit_sync_conflicting_code_keeps_the_typed_turn_limit",
    "provider::tests::turn_limit_sync::turn_limit_sync_turn_limit_does_not_renew_a_rejected_credential",
    "provider::tests::turn_limit_sync::turn_limit_sync_genuine_unsupported_model_still_corrects_the_protocol",
    "provider::tests::turn_limit_sync::turn_limit_sync_ordinary_transient_retains_one_same_wire_retry",
    "provider::tests::turn_limit_sync::turn_limit_sync_other_protocol_keeps_its_existing_transient_handling",
    "provider::tests::turn_limit_sync::turn_limit_sync_commandcode_special_errors_preserve_limit_class_and_advice",
    "provider::tests::turn_limit_sync::turn_limit_sync_overlapping_size_code_cannot_reenter_through_overflow",
    "provider::tests::turn_limit_sync::turn_limit_sync_ordinary_size_and_direct_chat_keep_round_scoped_admission",
    "provider::tests::turn_limit_sync::turn_limit_sync_active_checkpoint_rejection_yields_only_to_exact_limit",
    "provider::tests::turn_limit_sync::turn_limit_sync_committed_sse_cannot_start_catalog_correction",
    "provider::tests::turn_limit_sync::turn_limit_sync_corrected_limit_identifies_the_failing_wire_and_credential",
    "provider::tests::turn_limit_sync::turn_limit_sync_precommit_sse_still_allows_genuine_protocol_correction",
    "provider::tests::turn_limit_sync::turn_limit_sync_corrected_chat_limit_does_not_compact_saved_responses",
    "provider::tests::turn_limit_sync::turn_limit_sync_corrected_responses_runs_summary_and_retry_on_that_wire",
    "provider::tests::turn_limit_sync::turn_limit_sync_compacted_correction_does_not_discover_again",
    "provider::tests::turn_limit_sync::turn_limit_sync_repeated_transient_limit_is_terminal_before_fallback",
    "provider::tests::turn_limit_sync::turn_limit_sync_non_limit_transient_still_reaches_configured_alternate",
)

SESSION = (
    "turn_limit_sync_phased_full_105_preserves_serialized_tail_and_one_effect",
    "turn_limit_sync_phased_full_100_preserves_serialized_tail_and_one_effect",
    "turn_limit_sync_phased_short_100_preserves_serialized_tail_and_one_effect",
    "turn_limit_sync_phased_short_105_api_error_still_has_one_recovery_retry",
    "turn_limit_sync_repeated_exact_rejection_stops_after_one_summary_and_retry",
    "turn_limit_sync_delivered_current_text_blocks_later_rejection_recovery",
    "turn_limit_sync_cancel_during_gated_summary_keeps_history_and_effect",
    "turn_limit_sync_opt_out_during_gated_summary_keeps_history_and_effect",
    "turn_limit_sync_delivered_text_blocks_request_too_large_overlap",
    "turn_limit_sync_one_recovery_survives_tool_round_and_second_size_rejection",
    "turn_limit_sync_repeated_api_error_limit_never_sends_to_fallback",
    "turn_limit_sync_ordinary_api_error_after_recovery_reaches_fallback",
    "turn_limit_sync_delivered_text_blocks_api_error_limit_fallback",
    "turn_limit_sync_ordinary_api_error_after_delivery_reaches_fallback",
)

EXACT = {
    "http-400": "provider::tests::response_turn_limit_matches_only_exact_http_400_messages",
    "full-105": "provider::tests::response_turn_limit_accepts_the_full_observed_105_turn_variant",
    "precommit": "provider::tests::turn_limit_recovery_is_responses_only_and_precommit",
    "one-send": "provider::tests::a_responses_turn_limit_http_400_is_not_retried_inside_the_provider",
}

LIST = ["--list", "--format=terse"]
SUMMARY = re.compile(
    r"test result: ok\. ([0-9]+) passed; 0 failed; 0 ignored; 0 measured; "
    r"([0-9]+) filtered out(?:; finished in [0-9]+(?:\.[0-9]+)?s)?"
)


def cargo(command, *, show=True):
    print("+", *command, flush=True)
    # Let Cargo's stderr flow directly to the job, never into libtest evidence.
    output = []
    with subprocess.Popen(command, stdout=subprocess.PIPE, encoding="utf-8", errors="replace") as child:
        for line in child.stdout:
            if show:
                print(line, end="", flush=True)
            output.append(line)
        status = child.wait()
    if status:
        raise subprocess.CalledProcessError(status, command)
    return "".join(output)


def inventory(output):
    names = set()
    for line in output.splitlines():
        if not line:
            continue
        name = line.removesuffix(": test")
        if name == line or not name or name in names:
            raise ValueError(f"unexpected or duplicate libtest listing: {line!r}")
        names.add(name)
    return names


def check(key):
    target = ["--test", "turn_limit_sync"] if key == "session" else ["--lib"]
    base = ["cargo", "test", "--locked", "-p", "mercury-engine", *target]
    if key in EXACT:
        selector = EXACT[key]
        expected = (selector,)
        command = base + [selector, "--", "--exact"]
        listing = command + LIST
    else:
        selector = "turn_limit_sync_"
        expected = SESSION if key == "session" else LIBRARY
        command = base + [selector]
        listing = command + ["--"] + LIST

    # Count filtered cases from this target, not a historical workspace total.
    all_names = inventory(cargo(base + ["--"] + LIST, show=False))
    selected = inventory(cargo(listing))
    matches = {name for name in all_names if (name == selector if key in EXACT else selector in name)}
    if not selected or len(selected) != len(expected) or selected != set(expected) or selected != matches:
        raise ValueError(f"{key}: expected {sorted(expected)}, selected {sorted(selected)}, "
                         f"matched in full inventory {sorted(matches)}")

    filtered = len(all_names) - len(selected)
    print(f"{key}: expecting {len(expected)} passed, {filtered} filtered out", flush=True)
    output = cargo(command)
    # Individual pretty test lines can interleave. Require one complete success summary.
    summaries = [line for line in output.splitlines() if "test result:" in line]
    result = SUMMARY.fullmatch(summaries[0]) if len(summaries) == 1 else None
    if not result or result.groups() != (str(len(expected)), str(filtered)):
        raise ValueError(f"{key}: missing, ambiguous or incorrect libtest result")


def main(argv):
    if len(argv) != 1 or argv[0] not in ("library", *EXACT, "session"):
        print("expected one selection:", "library", *EXACT, "session", file=sys.stderr)
        return 2
    try:
        check(argv[0])
    except subprocess.CalledProcessError as error:
        print(error, file=sys.stderr)
        return error.returncode
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
