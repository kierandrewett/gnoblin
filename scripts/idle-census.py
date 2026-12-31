#!/usr/bin/env python3
"""Idle census of a headless Gnoblin session: wakeups per second per thread, thread count, memory.

usage: idle-census.py PREFIX CONFIG SETTLE SECONDS OUT.json [--keep]

Starts `PREFIX/bin/gnoblin --config CONFIG` on the headless backend in a private home, waits SETTLE seconds, then samples
/proc/PID/task/*/status (voluntary and involuntary context switches), status and smaps for SECONDS, writes OUT.json and prints a
table per process of the session (guardian, compositor, services).

A thread that sleeps in poll(2) and is woken is one voluntary switch, so the voluntary count does not depend on machine load; the
involuntary count (preemption) does, and is reported apart. CENSUS_ENV adds NAME=VALUE lines to the session's environment
(@ROOT@ is the private home), and CENSUS_CACHE names the XDG_CACHE_HOME to use instead of the home's own.
"""

import glob
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time

prefix, config, settle, seconds, out = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4]), sys.argv[5]
root = tempfile.mkdtemp(prefix="idle-census-")
os.makedirs(f"{root}/state")
os.makedirs(f"{root}/data")
os.makedirs(f"{root}/share")
os.makedirs(f"{root}/home")
os.makedirs(f"{root}/cache")
os.makedirs(f"{root}/config/gnoblin")
os.chmod(root, 0o700)
env = dict(os.environ)
for k in ("WAYLAND_DISPLAY", "GNOBLIN_CONFIG", "LD_LIBRARY_PATH"):
    env.pop(k, None)
cache_base = os.environ.get("CENSUS_CACHE", f"{root}/cache")
env.update(
    XDG_RUNTIME_DIR=root,
    XDG_STATE_HOME=f"{root}/state",
    XDG_CONFIG_HOME=f"{root}/config",
    XDG_DATA_HOME=f"{root}/data",
    XDG_DATA_DIRS=f"{root}/share",
    XDG_CACHE_HOME=cache_base,
    HOME=f"{root}/home",
    GNOBLIN_IPC_SOCKET=f"{root}/ipc.sock",
    GNOBLIN_BACKEND="headless",
    GNOBLIN_LOG="info",
    GNOBLIN_LOG_FORMAT="plain",
    OMP_THREAD_LIMIT="1",
)
for pair in filter(None, os.environ.get("CENSUS_ENV", "").split("\n")):
    k, _, v = pair.partition("=")
    env[k] = v.replace("@ROOT@", root)
log = open(f"{root}/log", "w")
session = subprocess.Popen(
    [f"{prefix}/bin/gnoblin", "--config", config], env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True
)
HZ = os.sysconf("SC_CLK_TCK")


def descendants(pid):
    kids = {}
    for p in glob.glob("/proc/[0-9]*"):
        try:
            st = open(p + "/stat").read()
            ppid = int(st[st.rindex(")") + 2 :].split()[1])
            kids.setdefault(ppid, []).append(int(p.split("/")[-1]))
        except Exception:
            pass
    out, stack = [], [pid]
    while stack:
        cur = stack.pop()
        out.append(cur)
        stack.extend(kids.get(cur, []))
    return out


def role(pid):
    try:
        cmd = open(f"/proc/{pid}/cmdline", "rb").read().replace(b"\0", b" ").decode(errors="replace")
    except Exception:
        return None
    if "gnoblin" not in cmd.split(" ")[0] and "/gnoblin" not in cmd.split(" ")[0]:
        return None
    m = re.search(r"--role (\w+)", cmd)
    return m.group(1) if m else "guardian"


def tasks(pid):
    res = {}
    for t in glob.glob(f"/proc/{pid}/task/*"):
        try:
            st = open(t + "/stat").read()
            name = st[st.index("(") + 1 : st.rindex(")")]
            f = st[st.rindex(")") + 2 :].split()
            ticks = int(f[11]) + int(f[12])
            stat = open(t + "/status").read()
            vol = int(re.search(r"^voluntary_ctxt_switches:\s+(\d+)", stat, re.M).group(1))
            nonv = int(re.search(r"^nonvoluntary_ctxt_switches:\s+(\d+)", stat, re.M).group(1))
            res[t.split("/")[-1]] = (name, ticks, vol, nonv)
        except Exception:
            pass
    return res


def memory(pid):
    d = {}
    try:
        status = open(f"/proc/{pid}/status").read()
        for key in ("VmRSS", "RssAnon", "RssFile", "RssShmem", "Threads"):
            m = re.search(rf"^{key}:\s+(\d+)", status, re.M)
            d[key] = int(m.group(1)) if m else 0
        roll = open(f"/proc/{pid}/smaps_rollup").read()
        for key in ("Pss", "Private_Dirty", "Private_Clean", "Shared_Clean", "Shared_Dirty"):
            d[key] = int(re.search(rf"^{key}:\s+(\d+)", roll, re.M).group(1))
        libs = {"Rss": 0, "Private_Dirty": 0, "Shared_Clean": 0, "Private_Clean": 0, "count": 0}
        cur = None
        for line in open(f"/proc/{pid}/smaps"):
            if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
                parts = line.split(None, 5)
                path = parts[5].strip() if len(parts) > 5 else ""
                # A plugin library: a `.so` that is not a system library or the session's own three.
                is_plugin = ".so" in path and not path.startswith(("/usr/", "/lib")) and "libgnoblin-" not in path
                cur = path if is_plugin else None
                if cur and "r-x" in parts[1]:
                    libs["count"] += 1
            elif cur:
                m = re.match(r"^(Rss|Private_Dirty|Shared_Clean|Private_Clean):\s+(\d+)", line)
                if m:
                    libs[m.group(1)] += int(m.group(2))
        d["plugin_maps"] = libs
    except Exception as e:
        d["error"] = str(e)
    return d


try:
    deadline = time.time() + 120
    while not os.path.exists(f"{root}/ipc.sock") and time.time() < deadline:
        time.sleep(0.5)
    time.sleep(settle)
    procs = {p: role(p) for p in descendants(session.pid)}
    procs = {p: r for p, r in procs.items() if r}
    a = {p: tasks(p) for p in procs}
    t0 = time.time()
    time.sleep(seconds)
    b = {p: tasks(p) for p in procs}
    T = time.time() - t0
    result = {"seconds": round(T, 1), "loadavg": open("/proc/loadavg").read().split()[:3], "procs": {}}
    for p, r in procs.items():
        threads = {}
        tot_v = tot_n = tot_t = 0
        for tid, (name, t1, v1, n1) in b.get(p, {}).items():
            t0_ = a[p].get(tid, (name, t1, v1, n1))
            g = threads.setdefault(
                re.sub(r"[-_#]?\d+$", "", name) or name, {"threads": 0, "vol": 0, "nonvol": 0, "ticks": 0}
            )
            g["threads"] += 1
            g["vol"] += v1 - t0_[2]
            g["nonvol"] += n1 - t0_[3]
            g["ticks"] += t1 - t0_[1]
            tot_v += v1 - t0_[2]
            tot_n += n1 - t0_[3]
            tot_t += t1 - t0_[1]
        result["procs"][f"{r}:{p}"] = {
            "threads": len(b.get(p, {})),
            "voluntary_per_s": round(tot_v / T, 1),
            "involuntary_per_s": round(tot_n / T, 1),
            "cpu_pct": round(100 * tot_t / HZ / T, 2),
            "memory_kb": memory(p),
            "by_thread": {
                k: {
                    "threads": g["threads"],
                    "vol_per_s": round(g["vol"] / T, 2),
                    "nonvol_per_s": round(g["nonvol"] / T, 2),
                    "cpu_pct": round(100 * g["ticks"] / HZ / T, 2),
                }
                for k, g in sorted(threads.items(), key=lambda kv: -kv[1]["vol"])
            },
        }
    json.dump(result, open(out, "w"), indent=1)
    for name, pr in result["procs"].items():
        mem = pr["memory_kb"]
        print(
            f"== {name}: threads {pr['threads']}  voluntary/s {pr['voluntary_per_s']}  involuntary/s {pr['involuntary_per_s']}  cpu {pr['cpu_pct']}%"
        )
        print(
            f"   RSS {mem.get('VmRSS', 0) // 1024} MB  anon {mem.get('RssAnon', 0) // 1024}  file {mem.get('RssFile', 0) // 1024}  shmem {mem.get('RssShmem', 0) // 1024}  PrivDirty {mem.get('Private_Dirty', 0) // 1024}  Pss {mem.get('Pss', 0) // 1024}  plugin maps {mem.get('plugin_maps')}"
        )
        for k, g in list(pr["by_thread"].items())[:14]:
            if g["vol_per_s"] >= 0.2:
                print(
                    f"   {k:24s} x{g['threads']:<3d} vol/s {g['vol_per_s']:7.2f}  nonvol/s {g['nonvol_per_s']:6.2f} cpu {g['cpu_pct']}%"
                )
finally:
    if "--keep" not in sys.argv:
        try:
            os.killpg(session.pid, signal.SIGTERM)
            session.wait(timeout=15)
        except Exception:
            try:
                os.killpg(session.pid, signal.SIGKILL)
            except Exception:
                pass
    print("log:", f"{root}/log")
