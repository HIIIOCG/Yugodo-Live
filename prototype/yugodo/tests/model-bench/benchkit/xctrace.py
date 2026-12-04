"""One app's CPU and memory out of an Instruments recording of a whole device, as a trace
table: for a program measured from outside (references/black-box.md).

Record with the Activity Monitor template, which samples every process about once a second:

    xcrun xctrace record --template 'Activity Monitor' --device <udid> --all-processes \\
        --time-limit 80s --output <run folder>/device.trace

then, in the runner:

    from benchkit import xctrace
    xctrace.write_system_csv(trace, "TheApp", os.path.join(folder, "system.csv"), zero)

`zero` is the wall-clock time (time.time()) of the runner's own t_ms = 0, so the rows land
on the same clock as the runner's other tables. Needs Xcode's `xcrun xctrace`.
"""
import datetime
import subprocess
import xml.etree.ElementTree as ET

PROCESS_TABLE = "sysmon-process"
THERMAL_TABLE = "device-thermal-state-intervals"
THERMAL = {"Nominal": 0, "Fair": 1, "Serious": 2, "Critical": 3}


def export(trace, *query):
    out = subprocess.run(["xcrun", "xctrace", "export", "--input", trace, *query], capture_output=True, text=True)
    if out.returncode != 0 or not out.stdout.strip():
        raise SystemExit(f"xctrace export 失敗（{trace}）：{out.stderr.strip()[-400:]}")
    return ET.fromstring(out.stdout)


def started(trace):
    """When the recording began, as a wall-clock time in seconds (time.time()'s scale)."""
    text = export(trace, "--toc").findtext("./run/info/summary/start-date")
    return datetime.datetime.fromisoformat(text).timestamp()


def rows(trace, schema):
    """A table's rows as {column mnemonic: (value, shown text)}. In the export a cell that
    repeats an earlier one is only a reference to it (`ref` → the cell with that `id`),
    and a cell with no value is a <sentinel/>."""
    node = export(trace, "--xpath", f'/trace-toc/run[@number="1"]/data/table[@schema="{schema}"]').find("node")
    if node is None:
        raise SystemExit(f"{trace} 裡沒有 {schema} 這張表。用 xcrun xctrace export --input <trace> --toc 看有哪些。")
    columns = [c.findtext("mnemonic") for c in node.find("schema").findall("col")]
    seen = {}
    for row in node.findall("row"):
        for cell in row.iter():
            if cell.get("id"):
                seen[cell.get("id")] = cell
        out = {}
        for name, cell in zip(columns, row):
            cell = seen.get(cell.get("ref"), cell)
            out[name] = (None, None) if cell.tag == "sentinel" else ((cell.text or "").strip(), cell.get("fmt", ""))
        yield out


def process_samples(trace, process):
    """(seconds into the recording, CPU time so far in ms, memory footprint in bytes) for
    each sample of the process with this name, as Instruments shows it. When it ran more
    than once, the one with the most samples."""
    by_pid = {}
    for row in rows(trace, PROCESS_TABLE):
        shown = row["process"][1] or ""          # "TheApp (1234)"
        name, _, pid = shown.rpartition(" (")
        if name != process:
            continue
        cpu_ns = sum(int(row[c][0]) for c in ("cpu-total-user", "cpu-total-system") if row[c][0])
        memory = int(row["memory-physical-footprint"][0] or 0)
        by_pid.setdefault(pid, []).append((int(row["time"][0]) / 1e9, cpu_ns / 1e6, memory))
    if not by_pid:
        raise SystemExit(f"錄到的資料裡沒有「{process}」這個程式。名稱要和 Instruments 顯示的一樣，而且錄的時候它要開著。")
    return max(by_pid.values(), key=len)


def thermal_states(trace):
    """(seconds into the recording when it began, state 0–3) for each stretch of the
    device's thermal state: 0 nominal, 1 fair, 2 serious, 3 critical."""
    return [(int(row["start"][0]) / 1e9, THERMAL.get(row["thermal-state"][0], -1)) for row in rows(trace, THERMAL_TABLE)]


def write_system_csv(trace, process, path, zero):
    """Writes t_ms, cpu_ms (a counter), footprint_bytes and thermal, one row a sample;
    returns how many rows. `zero`: the wall-clock time of t_ms = 0."""
    offset = (started(trace) - zero) * 1000
    states = thermal_states(trace)
    samples = process_samples(trace, process)
    with open(path, "w") as f:
        f.write("t_ms,cpu_ms,footprint_bytes,thermal\n")
        for seconds, cpu_ms, memory in samples:
            thermal = [state for began, state in states if began <= seconds][-1:] or [""]
            f.write(f"{seconds * 1000 + offset:.3f},{cpu_ms:.3f},{memory},{thermal[0]}\n")
    return len(samples)
