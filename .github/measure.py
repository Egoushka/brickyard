import os, re, shutil, statistics as st, subprocess, sys, time
T = sys.argv[1]; mac = sys.platform == "darwin"
def run(binary, args, state):
    env = dict(os.environ, XDG_STATE_HOME=f"{T}/{state}")
    t = time.perf_counter()
    p = subprocess.run(["/usr/bin/time", "-l" if mac else "-v", f"{T}/{binary}", *args], env=env, capture_output=True, text=True)
    s = time.perf_counter() - t
    m = re.search(r"(\d+)\s+maximum resident" if mac else r"Maximum resident set size \(kbytes\): (\d+)", p.stderr)
    if p.returncode: print("EXIT", p.returncode, p.stderr[-600:])
    return s * 1000, int(m[1]) / (1048576 if mac else 1024), p.stdout
def drop(db):
    for f in os.listdir(T):
        if f.startswith(db): os.remove(f"{T}/{f}")
for b in ("before", "after"): print(b, "binary bytes", os.path.getsize(f"{T}/{b}"))
print(run("after", ["languages", "fetch", "kotlin", "java", "bash"], "on")[2])
CASES = [("before", "off"), ("after", "off"), ("after", "on")]
for corpus in (os.getcwd(), f"{T}/okhttp"):
    base = ["--root", corpus, "--db"]
    idx, find, ver = {}, {}, {}
    for i in range(7):
        for c in CASES:
            db = f"{c[0]}-{c[1]}.db"; drop(db)
            r = run(c[0], base + [f"{T}/{db}", "index"], c[1]); idx.setdefault(c, []).append(r)
    for i in range(31):
        for c in CASES:
            db = f"{T}/{c[0]}-{c[1]}.db"
            find.setdefault(c, []).append(run(c[0], base + [db, "find", "parse request header value"], c[1]))
            ver.setdefault(c, []).append(run(c[0], ["--version"], c[1]))
    for name, d in (("index", idx), ("find", find), ("--version", ver)):
        for c, rs in d.items():
            ms = [r[0] for r in rs]; mb = [r[1] for r in rs]
            print(f"{os.path.basename(corpus)} {name} {c[0]}/{c[1]} n={len(rs)} median {st.median(ms):.1f} ms (min {min(ms):.1f} max {max(ms):.1f}) peak {st.median(mb):.1f} MB | {rs[-1][2].strip().splitlines()[:1] if name != 'find' else ''}")
