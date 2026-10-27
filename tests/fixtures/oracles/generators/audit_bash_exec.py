"""Run commands in bash against logging stubs, to see what bash would execute.

An audit tool, not a test: it uses a wall-clock kill for commands that loop.

Usage:
  python3 -I audit_bash_exec.py <in.jsonl> <out.jsonl> [--bash PATH] [--jobs N] [--timeout S]

Input lines: a JSON string (the command). Output lines, in input order:
  {"i": index, "parses": bash -n accepts it (null when it timed out twice),
   "timed_out": bool, "calls": [[name, arg, ...], ...] of both runs,
   "output": [bash's stdout and stderr of each run, last 4,000 characters],
   "rm": a call resolves to rm, "git_push": a call resolves to git push}

Each command runs twice, each time in its own new directory (cwd, HOME and
TMPDIR), removed afterwards, with only PATH=<stub dir>, HOME, TMPDIR, LANG=C,
the log path and BASH_ENV in the environment. Every external command name
bash may look up on PATH is a stub that appends its argv to the log in one
write and exits with T10A7_STATUS; there is no real binary on PATH. The first
run has every stub and every unknown command (through
command_not_found_handle) succeed, the second has them fail, so both branches
of `&&` and `||` after them are seen. On macOS the run is wrapped in
`sandbox-exec` with a profile that refuses file writes outside the run
directory and refuses to exec anything but bash and the stubs, so an absolute
path such as /bin/rm fails. Builtins run as usual, inside the run directory.
macOS only (sandbox-exec).

A call "resolves to" a command after the wrappers that run their argument:
timeout, nohup, nice, stdbuf, env, sudo and xargs (options skipped; xargs
without a command runs echo).
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

STUBS = """rm git sed cat ls grep xargs find timeout npm cargo make docker awk nohup nice stdbuf env
sudo touch mkdir mv cp head tail wc sort uniq tr cut diff file stat chmod chown ln date id curl
wget sh zsh python python3 node jq tee seq sleep less more ps kill a b x y z c C toString""".split()


def resolve(call):
    """The command a call runs after the wrappers that exec their argument."""
    name, args = call[0], list(call[1:])
    while True:
        if name == "timeout":
            i = 0
            while i < len(args) and args[i].startswith("-"):
                i += 2 if args[i] in ("-k", "-s", "--kill-after", "--signal") else 1
            args = args[i + 1:]  # the duration
        elif name == "nohup":
            pass
        elif name == "nice":
            i = 0
            while i < len(args) and args[i].startswith("-"):
                i += 2 if args[i] == "-n" else 1
            args = args[i:]
        elif name == "stdbuf":
            i = 0
            while i < len(args) and args[i].startswith("-"):
                i += 2 if args[i] in ("-i", "-o", "-e") else 1
            args = args[i:]
        elif name == "env":
            i = 0
            while i < len(args) and (args[i].startswith("-") or "=" in args[i]):
                i += 2 if args[i] in ("-u", "-C", "-S") else 1
            args = args[i:]
        elif name == "sudo":
            i = 0
            while i < len(args) and args[i].startswith("-"):
                i += 2 if args[i] in ("-u", "-g", "-C", "-p", "-h") else 1
            args = args[i:]
        elif name == "xargs":
            i = 0
            while i < len(args) and args[i].startswith("-"):
                takes = args[i] in ("-I", "-n", "-P", "-d", "-E", "-L", "-s", "-a")
                i += 2 if takes else 1
            args = args[i:] or ["echo"]
        else:
            return [name] + args
        if not args:
            return [name]
        name, args = args[0], args[1:]


def run_one(work, stub_dir, profile, bash, timeout, i, command):
    """Runs the command twice, once with every stub and every unknown command
    succeeding and once with them failing (`&&` and `||` then take the other
    branch), each in a new directory, and merges the calls of both runs."""
    base = ["/usr/bin/sandbox-exec", "-f", profile, bash, "--norc", "--noprofile"]
    parses, timed_out, calls, output = None, False, [], []
    for status in ("0", "1"):
        run = os.path.join(work, "run", f"{i}-{status}")
        os.makedirs(run)
        log = os.path.join(run, ".t10a7-log")
        # TMPDIR: bash writes here-documents to a temporary file. BASH_ENV
        # defines command_not_found_handle for this non-interactive shell.
        env = {"PATH": stub_dir, "HOME": run, "TMPDIR": run, "LANG": "C", "LC_ALL": "C",
               "T10A7_LOG": log, "T10A7_STATUS": status, "BASH_ENV": os.path.join(work, "bash_env")}
        try:
            if status == "0":
                # `bash -n` does not run anything; a timeout here is load, so
                # it is retried once with a longer limit, then left unknown.
                for limit in (timeout, 3 * timeout):
                    try:
                        parses = subprocess.run(base + ["-n", "-c", command], cwd=run, env=env,
                                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                                stderr=subprocess.DEVNULL, timeout=limit).returncode == 0
                        break
                    except subprocess.TimeoutExpired:
                        pass
            # Background jobs keep the output pipe open, so reading it to the
            # end also waits for them; on timeout the process group is killed.
            # A process group of its own (not a new session, under which
            # sandbox-exec takes seconds to start), so killpg reaches it all.
            proc = subprocess.Popen(base + ["-c", command], cwd=run, env=env, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, process_group=0)
            try:
                text, _ = proc.communicate(timeout=timeout)
            except subprocess.TimeoutExpired:
                timed_out = True
                # macOS answers EPERM when every process left in the group is
                # a zombie, ESRCH when the group is gone.
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except (PermissionError, ProcessLookupError):
                    pass
                text, _ = proc.communicate()
            output.append(text.decode("utf-8", "replace")[-4000:])
            if os.path.exists(log):
                raw = open(log, "rb").read().decode("utf-8", "surrogateescape")
                calls += [rec.split("\x1f") for rec in raw.split("\x1e") if rec]
        finally:
            shutil.rmtree(run, ignore_errors=True)
    resolved = [resolve(c) for c in calls]
    return {
        "i": i,
        "parses": parses,
        "timed_out": timed_out,
        "calls": calls,
        "output": output,
        "rm": any(r[0] == "rm" for r in resolved),
        "git_push": any(r[0] == "git" and len(r) > 1 and r[1] == "push" for r in resolved),
    }


def main():
    args = sys.argv[1:]
    opts = {"--bash": "/usr/local/bin/bash", "--jobs": "12", "--timeout": "3"}
    pos = []
    while args:
        a = args.pop(0)
        if a in opts:
            opts[a] = args.pop(0)
        else:
            pos.append(a)
    if len(pos) != 2:
        sys.exit(__doc__)
    commands = [json.loads(l) for l in open(pos[0], encoding="utf-8") if l.strip()]
    work = os.path.realpath(tempfile.mkdtemp(prefix="t10a7-audit-"))
    try:
        stub_dir = os.path.join(work, "stubs")
        os.makedirs(stub_dir)
        bash = opts["--bash"]
        for name in STUBS:
            path = os.path.join(stub_dir, name)
            # One append per call: the stubs of a pipeline run at the same
            # time, and separate writes would interleave.
            with open(path, "w") as f:
                f.write(f"#!{bash}\n"
                        'rec="${0##*/}"\n'
                        "for a in \"$@\"; do rec+=$'\\x1f'\"$a\"; done\n"
                        "printf '%s\\x1e' \"$rec\" >> \"$T10A7_LOG\"\nexit \"$T10A7_STATUS\"\n")
            os.chmod(path, 0o755)
        with open(os.path.join(work, "bash_env"), "w") as f:
            f.write('command_not_found_handle() { return "$T10A7_STATUS"; }\n')
        real_bash = os.path.realpath(bash)
        profile = os.path.join(work, "profile.sb")
        with open(profile, "w") as f:
            f.write("(version 1)\n(allow default)\n(deny file-write* (subpath \"/\"))\n"
                    f"(allow file-write* (subpath \"{work}/run\") (literal \"/dev/null\") "
                    "(regex #\"^/dev/fd/\") (regex #\"^/dev/tty\"))\n"
                    "(deny process-exec*)\n"
                    f"(allow process-exec* (literal \"{bash}\") (literal \"{real_bash}\") (subpath \"{stub_dir}\"))\n")
        timeout = float(opts["--timeout"])
        with ThreadPoolExecutor(int(opts["--jobs"])) as ex:
            results = list(ex.map(lambda ic: run_one(work, stub_dir, profile, bash, timeout, *ic), enumerate(commands)))
        with open(pos[1], "w", encoding="utf-8") as out:
            for r in results:
                out.write(json.dumps(r, ensure_ascii=False) + "\n")
        print(json.dumps({
            "commands": len(results),
            "parses": sum(1 for r in results if r["parses"]),
            "parse_unknown": sum(1 for r in results if r["parses"] is None),
            "timed_out": sum(r["timed_out"] for r in results),
            "rm": sum(r["rm"] for r in results),
            "git_push": sum(r["git_push"] for r in results),
        }))
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
