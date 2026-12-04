"""benchkit: turns a benchmark run's raw traces into numbers, a readable report, and a
before/after comparison, by the rules in a project's bench_spec.py. Standard library only.

    from benchkit import load_spec, write_run, compare_runs, cli
"""
from . import cli, digest, export, words  # noqa: F401
from .core import TRACE_SCHEMA, VERSION, load_spec, load_run, summarize  # noqa: F401
from .files import (baseline_for, compare_runs, git_state, new_run_folder, project_root, repeats,  # noqa: F401
                    set_baseline, write_compare, write_host, write_run)
