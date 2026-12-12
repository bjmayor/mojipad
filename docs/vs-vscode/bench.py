#!/usr/bin/env python3
"""Mojipad vs VS Code: time to first window, time until idle (CPU quiet),
memory (phys_footprint of the whole process tree). Both are launched hidden
with throwaway profiles; only processes started here are stopped."""
import json, os, re, shutil, subprocess, sys, time

ROOT = "/tmp/mojipad-vs"
MOJIPAD = sys.argv[1]
WINWAIT = f"{ROOT}/tools/winwait"
VSCODE_APP = "/Applications/Visual Studio Code.app"


def sh(cmd):
    return subprocess.run(cmd, capture_output=True, text=True).stdout


def front():
    return sh(["lsappinfo", "front"]).strip()


def tree(pid):
    rows = [l.split() for l in sh(["ps", "-axo", "pid=,ppid="]).splitlines()]
    kids = {}
    for p, pp in rows:
        kids.setdefault(int(pp), []).append(int(p))
    out, todo = [], [pid]
    while todo:
        p = todo.pop()
        out.append(p)
        todo.extend(kids.get(p, []))
    return out


def cpu(pids):
    total = 0.0
    for l in sh(["ps", "-o", "time=", "-p", ",".join(map(str, pids))]).split():
        m = re.match(r"(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)", l)
        if m:
            h = int(m.group(1) or 0)
            total += h * 3600 + int(m.group(2)) * 60 + float(m.group(3))
    return total


def memory(pids):
    kb = 0
    for p in pids:
        m = re.search(r"phys_footprint: ([\d.]+) (KB|MB|GB)", sh(["footprint", "--noCategories", str(p)]))
        if m:
            kb += float(m.group(1)) * {"KB": 1, "MB": 1024, "GB": 1024 * 1024}[m.group(2)]
    return kb / 1024


def launch_mojipad(file, data):
    # Exactly like VS Code: a hidden background app, through `open`.
    before = set(sh(["pgrep", "-f", "Mojipad.app/Contents/MacOS/mojipad"]).split())
    args = ["open", "-g", "-j", "-n", "-a", "/Applications/Mojipad.app", "--env", f"MOJIPAD_DATA_DIR={data}", "--env", "MOJIPAD_BACKGROUND=1"]
    if file:
        args += ["--args", file]
    subprocess.run(args)
    for _ in range(400):
        new = [p for p in sh(["pgrep", "-f", "Mojipad.app/Contents/MacOS/mojipad"]).split() if p not in before]
        if new:
            return int(new[0])
        time.sleep(0.005)
    raise SystemExit("Mojipad didn't start")


def launch_vscode(file, data):
    args = ["open", "-g", "-j", "-n", "-a", VSCODE_APP, "--args", "--user-data-dir", data, "--extensions-dir", f"{ROOT}/vsext", "--new-window"]
    if file:
        args.append(file)
    subprocess.run(args)
    for _ in range(400):
        out = sh(["pgrep", "-f", f"MacOS/Code .*--user-data-dir {data}"]).split()
        if out:
            return int(out[0])
        time.sleep(0.005)
    raise SystemExit("VS Code didn't start")


def run(app, file, data, label):
    f0 = front()
    t0 = time.time()
    pid = launch_mojipad(file, data) if app == "mojipad" else launch_vscode(file, data)
    w = subprocess.run([WINWAIT, str(pid)], capture_output=True, text=True).stdout.strip()
    t_win = time.time() - t0
    # Idle: the whole tree uses < 20 ms CPU per 250 ms, four times running.
    quiet, last, t_idle = 0, cpu(tree(pid)), None
    while time.time() - t0 < 120:
        time.sleep(0.25)
        now = cpu(tree(pid))
        if now - last < 0.02:
            quiet += 1
            if quiet == 4:
                t_idle = time.time() - t0 - 1.0
                break
        else:
            quiet = 0
        last = now
    pids = tree(pid)
    mem = memory(pids)
    shot = None
    if label:
        shot = f"{ROOT}/{label}.png"
        subprocess.run(["screencapture", "-x", "-o", "-l", w, shot])
    for p in reversed(pids):
        try:
            os.kill(p, 15)
        except ProcessLookupError:
            pass
    time.sleep(1.5)
    for p in pids:
        try:
            os.kill(p, 9)
        except ProcessLookupError:
            pass
    f1 = front()
    return {"app": app, "file": os.path.basename(file) if file else "-", "window_s": round(t_win, 3), "idle_s": round(t_idle, 2) if t_idle else None,
            "mem_mb": round(mem), "procs": len(pids), "front_kept": f0 == f1, "shot": shot}


def main():
    plan = json.loads(sys.argv[2])
    results = []
    for app, file, n, label in plan:
        for i in range(n):
            data = f"{ROOT}/data-{app}" if app == "vscode" else f"{ROOT}/data-mojipad-{len(results)}"
            if app == "vscode" and not os.path.exists(data):
                shutil.copytree(f"{ROOT}/vsdata", data)
            r = run(app, file, data, label if i == n - 1 else None)
            print(json.dumps(r, ensure_ascii=False), flush=True)
            results.append(r)
            time.sleep(1)


main()
