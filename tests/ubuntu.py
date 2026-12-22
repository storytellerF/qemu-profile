"""Optional OS acceptance. Requires a trusted, pristine Ubuntu amd64 cloud image.

All disk operations use a copy. The driver is allowed to run Python and
ssh-keygen. Only QEMU and the extracted CLI are visible to the application.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
import uuid

import native


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            sha.update(chunk)
    return sha.hexdigest()


def prepare(root, options):
    source = options.image.resolve(strict=True)
    assert digest(source) == options.sha256.lower(), 'Source digest mismatch'
    template = root / uuid.uuid4().hex
    template.mkdir()
    base = template / 'base.qcow2'
    shutil.copyfile(source, base)
    assert digest(base) == options.sha256.lower()
    with base.open('rb') as stream:
        header = stream.read(104)
    assert header.startswith(b'QFI\xfb') and not any(header[8:20]), 'Use standalone QCOW2'
    assert header[4:8] == b'\0\0\0\2' or (header[4:8] == b'\0\0\0\3' and not any(header[72:80]))
    capacity = 8 * 1024**3
    assert 0 < int.from_bytes(header[24:32], 'big') <= capacity, 'Use a cloud image up to 8 GiB'
    subprocess.run(['qemu-img', 'resize', '-q', '-f', 'qcow2', base, '8G'], check=True)
    base.chmod(0o400)
    m = base.stat()
    receipt = dict(os='ubuntu', arch='x86_64', graphical=True, ssh_user='developer',
                   media_sha256=options.sha256.lower(), appium_sha256=None)
    native.write(template / 'template.json',
                 dict(version=1, mode='template', base=str(base), virtual_size=capacity,
                      fingerprint=[m.st_dev, m.st_ino, m.st_size, m.st_mtime_ns],
                      sha256=digest(base), installation=receipt, user='developer',
                      source_name='clean-cloud', source_ports=[]))
    key = root / 'disposable'
    subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-C', 'fixture', '-N', '', '-f', key], check=True)
    with socket.socket() as s, socket.socket() as q:
        for sock in (s, q):
            sock.bind(('127.0.0.1', 0))
        ssh, qmp = s.getsockname()[1], q.getsockname()[1]
    profile = dict(name='ubuntu-lts', os='ubuntu', memory=1024, cpus=2, graphical=True,
                   state_dir=str(root / 'vm'), base_image=str(base), disk_size='8G',
                   media_sha256=options.sha256.lower(), access_key=str(key),
                   ssh_port=ssh, qmp_port=qmp, timeout=1200, qemu_args=['-accel', 'tcg', '-cpu', 'max'])
    if options.whpx_runtime:
        assert os.name == 'nt'
        profile.update(qemu_runtime='whpx-reset', qemu_args=['-accel', 'whpx', '-cpu', 'Westmere,-vmx,-svm'])
    native.write(root / 'guest.json', profile)
    return template


def exercise(root, options, binary):
    env = native.isolated(root, native.tools(root))
    if options.whpx_runtime:
        env['QEMU_PROFILE_WHPX_RUNTIME'] = str(options.whpx_runtime.resolve(strict=True))
    cli = Path(shutil.copy2(binary / native.CLI, root))
    template = prepare(root, options)
    name = 'ubuntu-lts'

    def run(*args, reject=False):
        reply = subprocess.run([cli, *args, '--json'], capture_output=True, cwd=root, env=env, timeout=1400)
        if reject:
            assert reply.returncode == 1 and not reply.stdout, (args, reply.stderr)
            return json.loads(reply.stderr)['error']
        assert reply.returncode == 0 and not reply.stderr, (args, reply.stderr)
        return json.loads(reply.stdout)

    def ready(gen):
        status = run('status', name)
        assert status['state'] == 'ready' and status['launch'] == gen and status['qmpReady']
        assert status['occupancy'] == 'idle'
        health = run('health', name)
        assert health['sshStatus'] == 'ready' and health['serviceStatus'] == 'disabled'

    report = run('doctor')
    assert not any(report[k] for k in ('python', 'bash', 'runtime'))
    run('import', 'guest.json')
    run('clone', template, name, '--template')
    print('PASS cloud template provisioned')
    launch = None
    try:
        started = time.monotonic()
        launch = run('start', name)['launch']
        ready(launch)
        print('PASS Ubuntu cloud-init, installation receipt and authenticated SSH in',
              round(time.monotonic() - started, 1), 's')
        run('screenshot', name, '--if-launch', launch, '-o', 'guest.png')
        assert (root / 'guest.png').read_bytes().startswith(native.PNG)
        # Corrupt only our disposable instance's host pins. A rejected
        # restart must not shut down an otherwise healthy guest.
        pins = root / 'vm/known_hosts'
        saved = pins.read_bytes()
        try:
            public = (root / 'disposable.pub').read_bytes().split()[:2]
            pins.write_bytes(b' '.join([saved.split()[0], *public]) + b'\n')
            assert 'identity' in run('health', name, reject=True)
            pins.unlink()
            assert 'pinned' in run('restart', name, '--if-launch', launch, reject=True)
        finally:
            pins.write_bytes(saved)
        ready(launch)
        print('PASS unknown host key, missing pin and restore')
        old = launch
        launch = run('restart', name, '--if-launch', old)['launch']
        assert old != launch
        run('stop', name, '--force', '--if-launch', old, reject=True)
        ready(launch)
        print('PASS ACPI restart and stale force denial')
        run('stop', name, '--wait', '--if-launch', launch)
        assert run('status', name)['state'] == 'stopped'
        launch = None
        print('PASS normal shutdown')
    finally:
        # Never signal by a bare PID. Clean up only the verified, isolated test.
        state = run('status', name)
        if state['pid'] and state['launch']:
            run('stop', name, '--force', '--if-launch', state['launch'])
        base = template / 'base.qcow2'
        assert digest(base) == native.load(template / 'template.json')['sha256']
        base.chmod(0o600)
        assert digest(options.image) == options.sha256.lower()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=Path('target/release'))
    parser.add_argument('--archive', type=Path)
    parser.add_argument('--image', required=True, type=Path)
    parser.add_argument('--sha256', required=True)
    parser.add_argument('--whpx-runtime', type=Path, help='Prepared whpx-reset directory on Windows')
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='qp2-') as temp:
        root = Path(temp).resolve()
        binary = native.unpack(options.archive, root) if options.archive else options.bin.resolve()
        exercise(root, options, binary)


if __name__ == '__main__':
    main()
