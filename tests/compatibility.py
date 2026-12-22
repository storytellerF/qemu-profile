# /// script
# requires-python = ">=3.10"
# dependencies = ["mcp==2.2.0"]
# ///
"""Exercise both launchers and the stdio status API using disposable TCG guests."""
import argparse
import asyncio
import base64
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client


def ports():
    with socket.socket() as ssh, socket.socket() as qmp:
        for s in (ssh, qmp):
            s.bind(('127.0.0.1', 0))
        return ssh.getsockname()[1], qmp.getsockname()[1]


async def check_server(cli, env):
    params = StdioServerParameters(command=str(cli), args=['mcp'], env=env)
    async with stdio_client(params) as streams:
        async with ClientSession(*streams) as session:
            await session.initialize()
            reply = await session.call_tool('qemu_docker_status', {})
            assert not reply.is_error
            guests = reply.structured_content['workGuests']['items']
            assert {item['name'] for item in guests} == {'work', 'native'}, guests
            for item in guests:
                assert item['screenAvailable']
                assert not {'state_dir', 'revision', 'launch', 'access_key'}.intersection(item)


def compare_plan(run, name):
    filename = name + '.json'
    # Use the shipped Python code as an oracle only in this compatibility test.
    legacy = json.loads(run('guest', 'plan', filename))
    plan = json.loads(run('plan', name, '--json'))
    args = plan['args'].copy()
    assert args[1] == name + '-' + '0' * 32
    args[1] = name
    assert args[6:9] == ['-S', '-uuid', '00000000-0000-0000-0000-000000000000']
    del args[6:9]  # extra paused admission and per-generation UUID in Rust
    assert args[-2] == '-qmp' and args[-1].startswith('unix:') and 'qpf' in args[-1]
    del args[-2:]  # separate private force channel
    assert legacy == [plan['executable'], *args], (legacy, args)


def compare_variants(root, run, profile):
    # Use additional installed profiles only after checking the original
    # two-instance MCP library. Planning must never touch firmware or disks.
    for name in ('windows-devices', 'ubuntu-headless'):
        state = root / (name + ' state')
        state.mkdir()
        ssh, qmp = ports()
        extra = dict(profile, name=name, state_dir=state.name, ssh_port=ssh, qmp_port=qmp,
                     memory=2048, cpus=2, qemu_runtime='system')
        if name == 'windows-devices':
            del extra['base_image']
            extra.update(os='windows', installer_iso='unused.iso', qemu_args=[
                '-machine', 'q35', '-accel', 'tcg', '-cpu', 'max', '-vga', 'std',
                '-device', 'qemu-xhci', '-device', 'usb-tablet',
            ], hardware_args=[
                '-drive', 'file={state}/code.fd,if=pflash,format=raw,readonly=on,unit=0',
                '-drive', 'file={state}/vars.fd,if=pflash,format=raw,unit=1',
                '-drive', 'file={disk},if=none,format=qcow2,id=osdisk',
                '-device', 'virtio-blk-pci,drive=osdisk',
                '-netdev', 'user,id=net,hostfwd=tcp:127.0.0.1:{ssh_port}-:22',
                '-device', 'e1000,netdev=net,mac=52:54:00:0a:0b:0c',
            ])
        else:
            del extra['qmp_port']
            extra.update(graphical=False, qemu_args=['-accel', 'kvm', '-cpu', 'host'])
        marker = state / 'installed.json'
        marker.write_text(json.dumps({'os': extra['os']}))
        config = name + '.json'
        (root / config).write_text(json.dumps(extra))
        run('import', config, '--json')
        compare_plan(run, name)
        assert list(state.iterdir()) == [marker]
    print('PASS: Windows UEFI, USB, virtio and headless Ubuntu KVM plan parity')


def contend(cli, env, root, run, legacy_first):
    """Attempt a real second launch while the other runtime holds admission."""
    hold = root / 'vm' / 'test-hold'
    hold.touch()
    legacy = [cli, 'guest', 'run', 'work.json']
    rust = [cli, 'start', 'work', '--json']
    first, second = (legacy, rust) if legacy_first else (rust, legacy)
    with subprocess.Popen(first, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            deadline = time.monotonic() + 15
            while True:
                live = json.loads(run('status', 'work'))
                if live['state'] == 'booting' and live['qmpReady']:
                    break
                assert proc.poll() is None and time.monotonic() < deadline, live['state']
                time.sleep(.1)
            assert live['occupancy'] == 'leased'
            denial = subprocess.run(second, cwd=root, env=env, capture_output=True, timeout=10)
            assert denial.returncode == 1, denial.stderr
            if legacy_first:
                assert json.loads(denial.stderr)['code'] == 'operation_in_progress', denial.stderr
            else:
                assert b'Guest lease in use: session.lock' in denial.stderr, denial.stderr
        finally:
            hold.unlink()
            _, errors = proc.communicate(timeout=30)
    assert proc.returncode == 0, errors
    ready = json.loads(run('status', 'work'))
    assert ready['state'] == 'ready' and ready['launch'] == live['launch'] and ready['pid'] == live['pid']
    run('stop', 'work', '--force', '--if-launch', ready['launch'])
    print('PASS: duplicate launch excluded during', 'Python' if legacy_first else 'Rust', 'acceptance')


def test(binary):
    cli = binary / ('qemu-profile.exe' if os.name == 'nt' else 'qemu-profile')
    with tempfile.TemporaryDirectory(prefix='qc-') as directory:
        root = Path(directory)
        env = dict(os.environ, QEMU_GUESTS_REGISTRY_DIR=str(root / 'registry'),
                   QEMU_PROFILE_HOME=str(root / 'catalog'), QEMU_ALPINE_BASE_DIR=str(root / 'alpine'),
                   QEMU_PROFILE_PYTHON=sys.executable)
        # Explicitly isolate the status adapter's Alpine service probes.
        ssh, docker = ports()
        (root / 'test.profile').write_text(f'VM_NAME=isolated\nSSH_PORT={ssh}\nDOCKER_DAEMON_PORT={docker}\n')
        env['QEMU_STATUS_PROFILE'] = str(root / 'test.profile')

        def run(*args):
            return subprocess.check_output([cli, *args], cwd=root, env=env, timeout=45)

        home = root / 'vm'
        home.mkdir()
        subprocess.run(['qemu-img', 'create', '-q', '-f', 'qcow2', home / 'disk.qcow2', '64M'], check=True)
        ssh_port, qmp_port = ports()
        profile = {
            'name': 'work', 'state_dir': 'vm', 'os': 'ubuntu', 'graphical': True,
            'access_key': 'unused', 'base_image': 'unused', 'media_sha256': '0'*64,
            'memory': 512, 'cpus': 1, 'timeout': 20, 'ssh_port': ssh_port, 'qmp_port': qmp_port,
            'qemu_args': ['-accel', 'tcg'],
            'acceptance': [sys.executable, '-c', 'import os, sys; sys.exit(os.path.exists(sys.argv[1]))',
                           '{state}/test-hold'],
        }
        receipt = dict(os='ubuntu', arch='x86_64', graphical=True, media_sha256='0'*64,
                       ssh_user='developer', appium_sha256=None)
        (home / 'installation.json').write_text(json.dumps(receipt))
        (home / 'installed.json').write_text('{"os":"ubuntu"}')
        (root / 'work.json').write_text(json.dumps(profile))
        run('import', 'work.json', '--json')
        compare_plan(run, 'work')
        run('create', '--preset', 'disk', '--name', 'native', '--memory', '512', '--cpus', '1', '--disk-size', '64M', '--json')
        try:
            for name in ('work', 'native'):
                run('start', name)
                assert json.loads(run('status', name))['screenAvailable']
                data = run('screenshot', name, '-o', '-')
                assert base64.b64encode(data).startswith(b'iVBORw0KGgo')
            library = json.loads(run('list', '--json'))
            assert len(library['machines']) == 2
            asyncio.run(check_server(cli, env))
            current = json.loads(run('guest', 'status', 'work.json'))
            assert current['phase'] == 'ready'
            assert current['launch'] == json.loads(run('status', 'work'))['launch']
            run('guest', 'stop', 'work.json', '--force', '--wait', '--if-launch', current['launch'])
            assert json.loads(run('status', 'work'))['state'] == 'stopped'
            print('PASS: plan parity, TCG, legacy registration and stop, screenshots and MCP')
            contend(cli, env, root, run, legacy_first=False)
            if os.name == 'posix':
                contend(cli, env, root, run, legacy_first=True)
                # The old Windows launcher rejects kill-on-close CI jobs.
                old = json.loads(run('guest', 'run', 'work.json').splitlines()[-1])['launch']
                live = json.loads(run('status', 'work'))
                assert live['state'] == 'ready' and old == live['launch'] != current['launch']
                assert run('screenshot', 'work', '-o', '-').startswith(b'\x89PNG')
                for cmd in (['start', 'work'], ['stop', 'work', '--force', '--if-launch', current['launch']]):
                    denied = subprocess.run([cli, *cmd, '--json'], cwd=root, env=env, capture_output=True)
                    assert denied.returncode == 1 and not json.loads(denied.stderr)['ok']
                run('stop', 'work', '--force', '--if-launch', old)
                assert json.loads(run('guest', 'status', 'work.json'))['phase'] == 'stopped'
                print('PASS: Rust attaches to Python-launched guest and fences previous generation')
        finally:
            try:
                if (home / 'running.json').is_file():
                    launch = json.loads((home / 'running.json').read_text())['launch']
                    run('guest', 'stop', 'work.json', '--force', '--wait', '--if-launch', launch)
            finally:
                native = json.loads(run('status', 'native'))
                if native.get('launch'):
                    run('stop', 'native', '--force', '--if-launch', native['launch'])

        compare_variants(root, run, profile)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=Path('target/debug'))
    test(parser.parse_args().bin.resolve())
