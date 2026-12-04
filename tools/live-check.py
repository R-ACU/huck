"""Wait for the live test transfer, capture only our own notification windows,
check the result. Usage:
    python -I tools/live-check.py <base> <pidA> <pidB> <outdir> [friend|stranger|eicar]
<pidB> is B's service (tray only). Its notifications live in a UI process the
service starts as its child (`huck.exe --ui`); the check finds it by parent PID,
measures the time from the service's event (trace line in b-err.txt) to the
visible notification, and waits until the UI process has ended again (cards
hide after 5 s).
friend/stranger: the file must arrive in B's download folder with the same SHA-256
(stranger: scanned by Defender first). eicar: it must stay in B's quarantine.
Start it right after live-start.ps1; if the notification is already up, the
timing is reported as not measured."""
import ctypes, ctypes.wintypes as wt, hashlib, json, os, re, sys, time
from PIL import ImageGrab
ctypes.windll.shcore.SetProcessDpiAwareness(2)
base, pid_a, pid_b, outdir = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
mode = sys.argv[5] if len(sys.argv) > 5 else 'friend'
u = ctypes.windll.user32
k = ctypes.windll.kernel32

class PE(ctypes.Structure):
    _fields_ = [('dwSize', wt.DWORD), ('cntUsage', wt.DWORD), ('th32ProcessID', wt.DWORD), ('th32DefaultHeapID', ctypes.c_size_t),
                ('th32ModuleID', wt.DWORD), ('cntThreads', wt.DWORD), ('th32ParentProcessID', wt.DWORD), ('pcPriClassBase', ctypes.c_long),
                ('dwFlags', wt.DWORD), ('szExeFile', ctypes.c_wchar * 260)]

def children(pid):
    """PIDs of huck.exe processes whose parent is `pid` (B's UI processes)."""
    k.CreateToolhelp32Snapshot.restype = wt.HANDLE
    snap = k.CreateToolhelp32Snapshot(2, 0)
    e = PE(); e.dwSize = ctypes.sizeof(PE); out = []
    ok = k.Process32FirstW(snap, ctypes.byref(e))
    while ok:
        if e.th32ParentProcessID == pid and e.szExeFile.lower() == 'huck.exe':
            out.append(e.th32ProcessID)
        ok = k.Process32NextW(snap, ctypes.byref(e))
    k.CloseHandle(snap)
    return out

def windows_of(pid):
    out = []
    @ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)
    def cb(h, _):
        p = wt.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(p))
        if p.value == pid and u.IsWindowVisible(h):
            n = u.GetWindowTextLengthW(h); b = ctypes.create_unicode_buffer(n + 1); u.GetWindowTextW(h, b, n + 1)
            r = wt.RECT(); u.GetWindowRect(h, ctypes.byref(r))
            out.append((b.value, (r.left, r.top, r.right, r.bottom)))
        return True
    u.EnumWindows(cb, 0)
    return out

ui_seen = set()
def notes():
    out = []
    for c in children(pid_b):
        ui_seen.add(c)
        out += [w for w in windows_of(c) if re.fullmatch(rf'Huck {c} \d+', w[0])]
    return out

def grab(tag):
    for i, (title, r) in enumerate(notes()):
        ImageGrab.grab(bbox=r, all_screens=True).save(os.path.join(outdir, f'live-{mode}-{tag}-{i}.png'))

def sha(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(1 << 20), b''): h.update(c)
    return h.hexdigest()

def incoming():
    try:
        with open(os.path.join(base, 'b', 'data', 'history.json'), encoding='utf-8') as f:
            return [t for t in json.load(f) if t.get('dir') == 'in']
    except (OSError, ValueError):
        return []

def first_event_ms():
    """Unix ms of B's first notice event (trace line, HUCK_TRACE=1)."""
    try:
        with open(os.path.join(base, 'b-err.txt'), encoding='utf-8', errors='replace') as f:
            for line in f:
                m = re.match(r'\[trace\] (\d+) service \d+ event \d+ Notice', line)
                if m: return int(m.group(1))
    except OSError:
        pass
    return None

dl = os.path.join(base, 'b', 'dl')
t0 = time.time(); shot_progress = False; visible_at = None
while time.time() - t0 < 180:
    if visible_at is None and notes():
        visible_at = time.time()
        ev = first_event_ms()
        if time.time() - t0 < 0.05:
            print('notification was already visible when the check started: timing not measured')
        elif ev:
            print(f'notification visible {visible_at * 1000 - ev:.0f} ms after the service event (UI processes: {sorted(ui_seen)})')
    files = os.listdir(dl) if os.path.isdir(dl) else []
    tr = incoming()
    state = tr[-1]['status']['state'] if tr else None
    if notes() and not shot_progress and not files and state in ('running', 'verifying'):
        print('notification windows of hidden B:', notes(), 'state', state)
        time.sleep(0.4)
        grab('progress')
        shot_progress = True
    done = state in ('done', 'quarantined', 'failed', 'canceled', 'declined')
    if (mode != 'eicar' and files) or (mode == 'eicar' and done):
        time.sleep(1.5)
        grab('done')
        tr = incoming()
        print('B transfer:', json.dumps(tr[-1], ensure_ascii=False) if tr else None)
        if mode == 'eicar':
            kept = os.path.join(base, 'b', 'data', 'quarantine-kept')
            print('download folder:', os.listdir(dl))
            print('quarantine-kept:', [(d, os.listdir(os.path.join(kept, d))) for d in os.listdir(kept)] if os.path.isdir(kept) else None)
            print('EICAR stayed in quarantine:', tr[-1]['status']['state'] == 'quarantined' and not os.listdir(dl))
        else:
            src_dir = os.path.join(base, 'src')
            src = os.path.join(src_dir, os.listdir(src_dir)[0])
            got = os.path.join(dl, files[0])
            print('received:', files, 'size', os.path.getsize(got))
            print('sha match:', sha(got) == sha(src), 'after', round(time.time() - t0, 1), 's')
        break
    time.sleep(0.01 if visible_at is None else 0.2)
else:
    print('TIMEOUT; B UI windows:', [windows_of(c) for c in children(pid_b)], 'history:', incoming())

# every card slides out after notify::AUTO_HIDE (5 s, also an open request or
# offer: the service keeps them); then the UI process must end in every mode.
t1 = time.time()
while children(pid_b) and time.time() - t1 < 90:
    time.sleep(0.5)
left = children(pid_b)
print('B UI process ended:', not left, f'({round(time.time() - t1, 1)} s after the result)' if not left else f'still running: {left}')
