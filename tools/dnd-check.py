"""Check a drag-and-drop test run (tools/dnd-test.ps1).
Usage: python -I tools/dnd-check.py <base> staged|friend|popup
staged: A's trace must show the drop on its own window, registered drop target,
        "dnd staged" (no friend selected), and nothing sent.
friend: A's trace must show the drop going straight to the selected friend; B's
        download folder must hold the dropped file and the dropped folder as a
        tree: same relative paths (empty folders too) and the same SHA-256.
popup:  like friend, but the drop went onto the tray popup ("popup send"), the
        popup closed after "Sent" and handed over to a notification; prints the
        cold start (tray click in the service to popup visible)."""
import hashlib, json, os, re, sys, time

base, mode = sys.argv[1], sys.argv[2]
src = os.path.join(base, 'src')

def trace(who):
    try:
        with open(os.path.join(base, f'{who}-err.txt'), encoding='utf-8', errors='replace') as f:
            return [l.rstrip() for l in f if '[trace]' in l and (' dnd' in l or 'dndtest' in l or ' popup' in l or 'test-popup' in l or 'Popup' in l)]
    except OSError:
        return []

def tree(root):
    """Relative paths of all folders and files below root, file -> sha256."""
    out = {}
    for d, dirs, files in os.walk(root):
        rel = os.path.relpath(d, root)
        if rel != '.':
            out[rel.replace('\\', '/') + '/'] = None
        for f in files:
            p = os.path.join(d, f)
            h = hashlib.sha256(open(p, 'rb').read()).hexdigest()
            out[os.path.relpath(p, root).replace('\\', '/')] = h
    return out

t0 = time.time()
want = {'staged': 'dnd staged', 'friend': 'dnd send', 'popup': 'popup send'}[mode]
while time.time() - t0 < 120 and not any(want in l for l in trace('a')):
    time.sleep(0.5)
for l in trace('a'):
    if 'hovered' not in l:
        print(l)
if mode == 'staged':
    ok = any('dnd staged' in l for l in trace('a')) and not any('dnd send' in l for l in trace('a'))
    print('STAGED (no friend, nothing sent):', ok)
    sys.exit(0 if ok else 1)

dl = os.path.join(base, 'b', 'dl')
expect = tree(src)
deadline = time.time() + 120
got = {}
while time.time() < deadline:
    got = tree(dl) if os.path.isdir(dl) else {}
    if got == expect:
        break
    time.sleep(1)
print('expected entries:', len(expect), 'received entries:', len(got))
for k in sorted(set(expect) | set(got)):
    if expect.get(k, 'missing') != got.get(k, 'missing'):
        print('  differs:', k, 'expected', expect.get(k, 'missing'), 'got', got.get(k, 'missing'))
try:
    hist = json.load(open(os.path.join(base, 'b', 'data', 'history.json'), encoding='utf-8'))
    last = [t for t in hist if t.get('dir') == 'in'][-1]
    print('B transfer status:', last['status'], 'folders:', [(f['name'], len(f.get('dirs', [])), f.get('path')) for f in last.get('folders', [])])
except (OSError, ValueError, IndexError) as e:
    print('B history:', e)
print('FOLDER AND FILE ARRIVED IDENTICAL:', got == expect)
ok = got == expect
if mode == 'popup':
    # the popup closes about a second after "Sent" and hands over to a notification
    deadline = time.time() + 30
    while time.time() < deadline and not any('out-note' in l for l in trace('a')):
        time.sleep(0.5)
    lines = trace('a')
    for l in lines:
        if 'popup-gone' in l or 'out-note' in l or 'popup-close' in l:
            print(l)
    def ms(l):
        return int(l.split()[1])
    click = [ms(l) for l in lines if 'event' in l and 'Popup' in l]
    vis = [ms(l) for l in lines if 'popup-visible' in l]
    placed = [ms(l) for l in lines if 'popup-placed' in l]
    if click and vis:
        print('popup cold start: tray click to placed %d ms, to visible %d ms' % ((placed[0] - click[0]) if placed else -1, vis[0] - click[0]))
    closed = any('popup-gone Sent' in l for l in lines)
    noted = any('out-note' in l for l in lines)
    print('POPUP CLOSED AFTER SENDING:', closed, ' NOTIFICATION TOOK OVER:', noted)
    ok = ok and closed and noted
sys.exit(0 if ok else 1)
