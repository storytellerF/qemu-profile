"""Exercise GTK/WebKit through AT-SPI on a private Xvfb display.

Test driver only. Run in a fresh dbus-run-session with xvfb-run and openbox.
The application and its CLI get their own home and a QEMU-only search path.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from PIL import ImageGrab
from Xlib import X, Xatom, display, protocol
import pyatspi

import native


def descendants(node, depth=0):
    if depth > 30:
        return
    yield node
    for child in node:
        if child:
            yield from descendants(child, depth + 1)


def find(process, name, action=False, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        assert process.poll() is None, process.returncode
        try:
            for app in pyatspi.Registry.getDesktop(0):
                if app.get_process_id() != process.pid:
                    continue
                for node in descendants(app):
                    if node.name == name:
                        if not action:
                            return
                        if node.getRoleName() == 'push button' and node.getState().contains(pyatspi.STATE_ENABLED):
                            if node.queryAction().doAction(0):
                                return
        except (RuntimeError, LookupError):
            pass  # WebKit may replace the subtree during a render.
        time.sleep(.2)
    raise TimeoutError(name)


def close_window(process):
    # Ask the same GTK window to close using its advertised window-manager
    # protocol. Sending Alt+F4 after an asynchronous dialog action races focus.
    server = display.Display()
    try:
        atom = server.intern_atom
        root = server.screen().root
        clients = root.get_full_property(atom('_NET_CLIENT_LIST'), Xatom.WINDOW)
        windows = []
        for xid in clients.value:
            window = server.create_resource_object('window', xid)
            owner = window.get_full_property(atom('_NET_WM_PID'), Xatom.CARDINAL)
            if owner and owner.value[0] == process.pid and window.get_wm_name() == 'QEMU Profile':
                windows.append(window)
        window, = windows
        close = atom('WM_DELETE_WINDOW')
        assert close in window.get_wm_protocols()
        event = protocol.event.ClientMessage(window=window, client_type=atom('WM_PROTOCOLS'),
                                             data=(32, [close, X.CurrentTime, 0, 0, 0]))
        window.send_event(event)
        server.sync()
    finally:
        server.close()
    assert process.wait(15) == 0


def run_desktop(binary, root, output):
    env = native.isolated(root, native.tools(root))
    for name in ('XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME'):
        env[name] = str(root / name)
    env.update(WEBKIT_DISABLE_DMABUF_RENDERER='1', LIBGL_ALWAYS_SOFTWARE='1', GTK_A11Y='always')
    gui, cli = (Path(shutil.copy2(binary / name, root)) for name in (native.GUI, native.CLI))

    def run(*args):
        return json.loads(subprocess.check_output([cli, *args, '--json'], cwd=root, env=env, timeout=30))

    def snap(name):
        if output:
            output.mkdir(exist_ok=True, parents=True)
            ImageGrab.grab(xdisplay=os.environ['DISPLAY']).save(output / ('linux-' + name + '.png'))

    native.fixture(root, 'ubuntu-tcg', cli)
    run('import', 'ubuntu-tcg.json')
    run('create', '--preset', 'windows', '--name', 'windows-dev')
    doctor = run('doctor')
    assert not any(doctor[k] for k in ('runtime', 'bash', 'python'))
    process = subprocess.Popen([gui], cwd=root, env=env)
    try:
        def click(text):
            find(process, text, action=True)

        find(process, 'ubuntu-tcg')
        find(process, 'windows-dev')
        time.sleep(.6)
        snap('library')
        click('ubuntu-tcg')
        click('启动')
        click('确认启动')
        find(process, 'ubuntu-tcg 当前画面', timeout=35)
        click('刷新画面')
        time.sleep(1)
        first = run('status', 'ubuntu-tcg')
        assert first['state'] == 'ready' and first['qmpReady'] and first['launch']
        snap('running')
        click('强制退出')
        find(process, '确认强制退出')
        snap('confirm')
        click('取消')
        find(process, '强制退出')
        close_window(process)
        after = run('status', 'ubuntu-tcg')
        assert after['launch'] == first['launch'] and after['qmpReady']
        run('screenshot', 'ubuntu-tcg', '-o', 'survived.png')
        assert (root / 'survived.png').read_bytes().startswith(native.PNG)
        print('PASS Linux desktop, native launch, preview, confirmation and survival after GUI exit')
    except BaseException:
        snap('failure')
        raise
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(10)
        state = run('status', 'ubuntu-tcg')
        if state['pid']:
            run('stop', 'ubuntu-tcg', '--force', '--if-launch', state['launch'])
        assert run('status', 'ubuntu-tcg')['state'] == 'stopped'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=Path('target/release'))
    parser.add_argument('--archive', type=Path)
    parser.add_argument('--output', type=Path)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='qp2-') as temp:
        root = Path(temp).resolve()
        binary = native.unpack(options.archive, root) if options.archive else options.bin.resolve()
        run_desktop(binary, root, options.output)


if __name__ == '__main__':
    main()
