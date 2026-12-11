"""Record a terminal session in a real pty as an asciicast v2 file.

Usage: python3 rec.py <script.json> <out.cast>
The script is a list of steps: ["type", text], ["key", name], ["sleep", s], ["run", cmd].
It runs bash in /tmp/demo/shop (made by setup.sh) with /tmp/demo/bin first on PATH:
put the revu binary there, and fake-agent as `agent` for agent.json. Render with
`agg --font-family "JetBrains Mono" --font-size 15 --theme github-dark --idle-time-limit 2 out.cast out.gif`.
"""
import fcntl, json, os, pty, select, struct, sys, termios, threading, time

W, H = 104, 28
KEYS = {"enter": "\r", "esc": "\x1b", "tab": "\t", "down": "\x1b[B", "up": "\x1b[A"}

steps = json.load(open(sys.argv[1]))
out_path = sys.argv[2]
env = dict(os.environ, TERM="xterm-256color", PS1="\\[\\e[1;36m\\]~/shop\\[\\e[0m\\] $ ",
           PATH="/tmp/demo/bin:" + os.environ["PATH"], HOME="/tmp/demo/home", COLUMNS=str(W), LINES=str(H))
pid, fd = pty.fork()
if pid == 0:
    os.chdir("/tmp/demo/shop")
    os.execvpe("bash", ["bash", "--norc", "--noprofile", "-i"], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", H, W, 0, 0))
events, start, done = [], time.time(), False

def reader():
    while not done:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                return
            if not data:
                return
            events.append([round(time.time() - start, 3), "o", data.decode("utf-8", "replace")])

t = threading.Thread(target=reader, daemon=True)
t.start()
time.sleep(0.8)
for step in steps:
    kind, arg = step[0], step[1]
    if kind == "type":
        for ch in arg:
            os.write(fd, ch.encode())
            time.sleep(0.045)
    elif kind == "key":
        os.write(fd, KEYS.get(arg, arg).encode())
    elif kind == "sleep":
        time.sleep(arg)
    elif kind == "run":
        os.write(fd, (arg + "\r").encode())
time.sleep(0.5)
done = True
t.join()
with open(out_path, "w") as f:
    f.write(json.dumps({"version": 2, "width": W, "height": H, "env": {"TERM": "xterm-256color"}}) + "\n")
    for e in events:
        f.write(json.dumps(e) + "\n")
os.kill(pid, 9)
