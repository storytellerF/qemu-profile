"""Run the extracted CLI against disposable TCG guests, with only QEMU on PATH.

Python drives the test. No Python process, shell, test script or source checkout
is needed by the programs under test. The synthetic acceptance hook exercises
the launch transaction only. It deliberately makes no claim about an OS boot.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import tempfile
import time
import uuid
import zipfile

SUFFIX = '.exe' if os.name == 'nt' else ''
CLI = 'qemu-profile' + SUFFIX
GUI = 'qemu-profile-gui' + SUFFIX
PNG = b'\x89PNG\r\n\x1a\n'


def unpack(archive, root):
    if archive.is_dir():
        archive, = archive.glob('qemu-profile-*.zip')
    digest, filename = archive.with_suffix('.zip.sha256').read_text().split()
    assert filename == archive.name and hashlib.sha256(archive.read_bytes()).hexdigest() == digest
    with zipfile.ZipFile(archive) as package:
        for info in package.infolist():
            path = Path(info.filename)
            assert path.parts[0] == archive.stem and '..' not in path.parts
            assert path.suffix.lower() not in {'.qcow2', '.iso', '.raw', '.pem', '.key', '.vhdx'}
            assert path.name not in {'known_hosts', 'owner.json', 'running.json', 'installed.json'}
        package.extractall(root)
    binary = root / archive.stem
    assert (binary / 'runtime/scripts/guest-vm.py').is_file()
    for program in (CLI, GUI):
        (binary / program).chmod(0o755)
    return binary


def tools(root):
    """Use a sanitized directory even when QEMU came from a Unix toolchain."""
    dest = root / 'tools/bin'
    dest.mkdir(parents=True)
    for program in ('qemu-system-x86_64', 'qemu-img'):
        source = Path(shutil.which(program) or program).resolve(strict=True)
        if os.name == 'posix':
            (dest / program).symlink_to(source)
            continue
        # Only native runtime dependencies and firmware, never the rest of PATH.
        shutil.copy2(source, dest)
        for dep in source.parent.glob('*.dll'):
            if dep.name.lower().startswith(('msys-', 'cygwin', 'python')):
                continue
            if not (dest / dep.name).exists():
                shutil.copy2(dep, dest)
        for subdir in ('share/qemu', 'share/qemu/firmware', 'share', 'pc-bios', 'qemu'):
            if program != 'qemu-system-x86_64':
                continue
            src = source.parent.parent / subdir if source.parent.name == 'bin' else source.parent / subdir
            if (src / 'bios-256k.bin').is_file():
                target = dest.parent / subdir if source.parent.name == 'bin' else dest / subdir
                shutil.copytree(src, target, dirs_exist_ok=True)
                break
    return dest


def isolated(root, search):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(('QEMU_', 'PYTHON', 'UV_'))}
    env.update(PATH=str(search), QEMU_PROFILE_HOME=str(root / 'lib'),
               QEMU_GUESTS_REGISTRY_DIR=str(root / 'registry'),
               QEMU_ALPINE_BASE_DIR=str(root / 'alpine'),
               QEMU_PROFILE_PYTHON=str(root / 'missing/python'),
               QEMU_BASH_BINARY=str(root / 'missing/bash'),
               QEMU_PROFILE_JOB_LIFETIME='inherit', HOME=str(root), USERPROFILE=str(root))
    for program in ('python', 'python3', 'uv', 'bash', 'sh', 'powershell', 'pwsh', 'ssh'):
        assert not shutil.which(program, path=env['PATH']), program
    return env


def write(path, data):
    path.write_text(json.dumps(data), encoding='utf8')


def load(path):
    return json.loads(path.read_bytes())


def fixture(root, name, cli):
    home = root / (name + ' vm,数据')
    home.mkdir()
    subprocess.run(['qemu-img', 'create', '-q', '-f', 'qcow2', home / 'disk.qcow2', '64M'], check=True)
    with socket.socket() as s, socket.socket() as q:
        for sock in (s, q):
            sock.bind(('127.0.0.1', 0))
        ssh, qmp = s.getsockname()[1], q.getsockname()[1]
    profile = dict(name=name, os='ubuntu', graphical=True, memory=512, cpus=1, timeout=20,
                   ssh_port=ssh, qmp_port=qmp, qemu_args=['-accel', 'tcg'], disk_size='64M',
                   state_dir=home.name, base_image='unused', access_key='private-test-key',
                   media_sha256='0' * 64, acceptance=[str(cli), '--version'])
    write(home / 'installation.json', dict(os='ubuntu', arch='x86_64', ssh_user='developer',
          graphical=True, media_sha256=profile['media_sha256'], appium_sha256=None))
    write(home / 'installed.json', {'os': 'ubuntu'})
    write(root / (name + '.json'), profile)
    return home, profile


def location(path):
    ns = os.readlink('/proc/self/ns/pid') if os.name == 'posix' else ''
    name = os.path.normcase(str(path.resolve()))
    return hashlib.sha256(os.fsencode('\0'.join([socket.gethostname(), ns, name]))).hexdigest()


@contextmanager
def guarded(path):
    with path.open('a+b') as guard:
        if os.name == 'nt':
            import msvcrt
            guard.seek(0)
            msvcrt.locking(guard.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(guard, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def crash(home, launch):
    """Terminate only our test process using a birth-checked kernel reference."""
    record = load(home / 'running.json')
    assert record['launch'] == launch and home.parent.name.startswith('qp2-')
    pid, (_, birth) = record['pid'], record['identity']
    if os.name == 'nt':
        import ctypes as c
        kernel = c.WinDLL('kernel32', use_last_error=True)
        kernel.OpenProcess.restype = c.c_void_p
        handle = c.c_void_p(kernel.OpenProcess(0x101001, 0, pid))
        assert handle.value
        try:
            times = [c.c_ulonglong() for _ in range(4)]
            assert kernel.GetProcessTimes(handle, *(c.byref(t) for t in times))
            assert times[0].value == birth and load(home / 'running.json') == record
            assert kernel.TerminateProcess(handle, 9)
            assert kernel.WaitForSingleObject(handle, 10000) == 0
        finally:
            kernel.CloseHandle(handle)
    else:
        fd = os.pidfd_open(pid)
        try:
            stat = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
            assert stat[19] == birth and load(home / 'running.json') == record
            signal.pidfd_send_signal(fd, signal.SIGKILL)
        finally:
            os.close(fd)


@contextmanager
def unresponsive(home, launch):
    """Suspend only our Linux VM to exercise a non-responsive QMP event loop."""
    record = load(home / 'running.json')
    assert home.parent.name.startswith('qp2-') and record['launch'] == launch
    pid, (_, birth) = record['pid'], record['identity']
    fd = os.pidfd_open(pid)
    try:
        stat = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
        assert stat[19] == birth and load(home / 'running.json') == record
        signal.pidfd_send_signal(fd, signal.SIGSTOP)
        yield
    finally:
        try:
            signal.pidfd_send_signal(fd, signal.SIGCONT)
        except ProcessLookupError:
            pass
        os.close(fd)


def work_clone(root, receipt, profile, run, denied):
    """Verify the clone transaction without asking a blank disk to pass SSH."""
    template = root / uuid.uuid4().hex
    template.mkdir()
    base = template / 'base.qcow2'
    subprocess.run(['qemu-img', 'create', '-q', '-f', 'qcow2', base, '64M'], check=True)
    base.chmod(0o400)
    m = base.stat()
    manifest = dict(version=1, mode='template', base=str(base), virtual_size=64 * 1024**2,
                    fingerprint=[m.st_dev, m.st_ino, m.st_size, m.st_mtime_ns],
                    sha256=hashlib.sha256(base.read_bytes()).hexdigest(), installation=receipt,
                    user='developer', source_name='blank', source_ports=[profile['ssh_port']])
    key = root / 'disposable'
    # The test fixture generator runs outside the product's restricted PATH.
    subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'fixture', '-f', key], check=True)
    seen = set()
    instances = set()
    for name in ('first', 'second'):
        with socket.socket() as s, socket.socket() as q:
            for sock in (s, q):
                sock.bind(('127.0.0.1', 0))
            ssh, qmp = s.getsockname()[1], q.getsockname()[1]
        target = root / ('clone ' + name)
        doc = dict(profile, name=name, state_dir=str(target), ssh_port=ssh, qmp_port=qmp,
                   access_key=str(key), base_image=str(base))
        del doc['acceptance']
        write(root / f'{name}.json', doc)
        vm = run('import', f'{name}.json')['id']
        meta = template / 'template.json'
        write(meta, dict(manifest, source_ports=[ssh]))
        denied('clone', template, name, '--template')
        assert not target.exists()
        write(meta, dict(manifest, sha256='0' * 64))
        denied('clone', template, name, '--template')
        assert not target.exists()
        write(meta, manifest)
        run('clone', template, name, '--template')
        denied('clone', template, name, '--template')
        assert run('status', name)['id'] == vm
        layer = load(target / 'disk-layer.json')
        assert layer['mode'] == 'clone' and layer['guest'] == str(target)
        assert layer['instance'] == load(target / 'seed/meta-data')['instance-id']
        assert hashlib.sha256((target / 'seed.iso').read_bytes()).hexdigest() == layer['seed_sha256']
        assert layer['binding']['ssh_port'] == ssh and layer['binding']['qmp_port'] == qmp
        assert not (seen & {vm, ssh, qmp}) and layer['instance'] not in instances
        seen.update([vm, ssh, qmp])
        instances.add(layer['instance'])
        assert not any((target / f).exists() for f in ('known_hosts', 'running.json', 'installed.json',
                                                      'session.lock', 'test-environment.lock', 'native-launch.json'))
        leaf = target / 'disk.qcow2'
        info = json.loads(subprocess.check_output(['qemu-img', 'info', '--output=json', leaf]))
        assert Path(info['backing-filename']).samefile(base) and not leaf.samefile(base)
        (target / 'seed.iso').write_bytes(b'corrupted')
        assert 'seed' in denied('start', vm).lower()
        assert not (target / 'running.json').exists()
    assert hashlib.sha256(base.read_bytes()).hexdigest() == manifest['sha256']
    assert base.stat().st_mtime_ns == m.st_mtime_ns
    base.chmod(0o600)
    print('PASS two independent Ubuntu template clones, seed integrity and unique instance identities', flush=True)


def verify(binary, root, env, shutdown_timeout=False):
    standalone = root / 'standalone'
    standalone.mkdir()
    cli = standalone / CLI
    shutil.copy2(binary / CLI, cli)

    def call(*args, program=cli, extra=None):
        return subprocess.run([program, *args, '--json'], capture_output=True, cwd=root,
                              env={**env, **(extra or {})}, timeout=88 if args[0] == 'restart' else 50)

    def run(*args, **kwargs):
        reply = call(*args, **kwargs)
        assert reply.returncode == 0, (args, reply.stderr.decode(errors='replace'))
        assert not reply.stderr, reply.stderr
        return json.loads(reply.stdout)

    def denied(*args, code=None):
        reply = call(*args)
        assert reply.returncode == 1 and not reply.stdout, (args, reply.stdout, reply.stderr)
        err = json.loads(reply.stderr)
        assert not err['ok'] and err['code'] and err['error'], err
        if code:
            assert err['code'] == code, err
        return err['error']

    def status():
        return run('status', 'work')

    def quit_vm(name, launch):
        assert launch
        return run('stop', name, '--force', '--if-launch', launch)

    report = run('doctor')
    assert report['qemu'] and report['imageTool'] and 'tcg' in report['accelerators']
    assert not any(report[k] for k in ('python', 'bash', 'runtime'))
    assert run('list', program=binary / CLI)['machines'] == []
    assert not (standalone / 'runtime').exists()
    # A legacy backend in the same library must not require an interpreter.
    (Path(env['QEMU_ALPINE_BASE_DIR']) / 'vms/alpine-docker').mkdir(parents=True)
    assert run('status', 'alpine-docker')['state'] == 'stopped'
    assert run('list', program=binary / CLI)['warnings'] == []

    home, profile = fixture(root, 'work', cli)
    reg = Path(env['QEMU_GUESTS_REGISTRY_DIR'])
    reg.mkdir(exist_ok=True)
    vm_id = hashlib.sha256(os.path.normcase(str(home.resolve())).encode()).hexdigest()[:24]
    original = {k: profile[k] for k in ('name', 'memory', 'cpus', 'os', 'graphical', 'ssh_port', 'qmp_port')}
    write(reg / (vm_id + '.json'), dict(original, id=vm_id, state_dir=str(home.resolve())))
    assert status()['id'] == vm_id and not status()['managed']
    denied('start', 'work')
    assert run('import', 'work.json')['id'] == vm_id
    assert [v['id'] for v in run('list')['machines'] if v['os'] == 'ubuntu'] == [vm_id]
    denied('import', 'work.json')
    # The path in an imported legacy record may use another spelling.
    if os.name == 'nt':
        import ctypes
        short = ctypes.create_unicode_buffer(32768)
        assert ctypes.windll.kernel32.GetShortPathNameW(str(home), short, len(short))
        aliases = [str(home).swapcase(), short.value]
    else:
        link = root / 'alias'
        link.symlink_to(home, target_is_directory=True)
        aliases = [str(link)]
    for alias in aliases:
        write(root / 'alias.json', dict(profile, state_dir=alias))
        assert 'already in your library' in denied('import', 'alias.json')
    assert status()['managed'] and status()['nativeLifecycle']
    assert all(x not in json.dumps(status()) for x in ('private-test-key', 'state_dir', 'access_key'))
    assert run('show', vm_id)['memory'] == 512
    rev = status()['revision']
    write(root / 'work.json', dict(profile, memory=576))
    run('edit', vm_id, 'work.json', '--if-revision', rev)
    denied('edit', vm_id, 'work.json', '--if-revision', rev, code='revision_changed')
    assert status()['memory'] == 576
    plan = run('plan', vm_id)
    assert '-S' in plan['args'] and plan['accelerator'] == 'tcg'
    assert plan['args'][plan['args'].index('-qmp') + 1].startswith('unix:')
    print('PASS standalone discovery, registration, revision and plan', flush=True)

    with socket.socket() as s:
        s.bind(('127.0.0.1', profile['ssh_port']))
        s.listen()
        denied('start', vm_id, code='port_unavailable')
    assert not (home / 'running.json').exists()
    for guard in ('session.guard', 'test-environment.guard', 'stop.guard'):
        with guarded(home / guard):
            denied('start', vm_id, code='operation_in_progress')
    reservation = home / 'dedicated.json'
    write(reservation, {'scope': 'test-only'})
    assert status()['occupancy'] == 'reserved' and status()['busy']
    assert not run('status', vm_id, extra={'QEMU_GUEST_SCOPE': 'test-only'})['busy']
    denied('start', vm_id, code='scope_denied')
    write(reservation, {'scope': ''})
    assert status()['occupancy'] == 'unknown' and status()['busy']
    denied('start', vm_id)
    reservation.unlink()
    disk = home / 'disk.qcow2'
    install = home / 'installed.json'
    write(install, {'os': 'windows'})
    assert 'acceptance receipt' in denied('start', vm_id)
    write(install, {'os': 'ubuntu'})
    alias = home / 'other.qcow2'
    os.link(disk, alias)
    try:
        assert 'shared' in denied('start', vm_id)
    finally:
        alias.unlink()
    # The first cold boot after a legacy installation seals the accepted
    # disk as a private base. An invalid marker must not replace the disk.
    marker = home / 'layer-after-install.json'
    m = disk.stat()
    write(marker, {'disk': [0, 0]})
    assert 'changed' in denied('start', vm_id)
    assert disk.stat().st_ino == m.st_ino
    sealed = hashlib.sha256(disk.read_bytes()).hexdigest()
    write(marker, {'disk': [m.st_dev, m.st_ino]})
    other, _ = fixture(root, 'peer', cli)
    run('import', 'peer.json')
    try:
        with ThreadPoolExecutor(max_workers=3) as pool:
            replies = list(pool.map(lambda name: call('start', name), ('work', 'work', 'peer')))
        assert sorted(r.returncode for r in replies[:2]) == [0, 1], [r.stderr for r in replies]
        assert replies[2].returncode == 0, replies[2].stderr
        launched = json.loads(next(r.stdout for r in replies[:2] if not r.returncode))
        launch = launched['launch']
        assert launch == status()['launch'] == launched['machine']['launch']
        assert status()['state'] == 'ready' and status()['sshStatus'] != 'ready'
        assert status()['qmpReady'] and run('status', 'peer')['qmpReady']
        assert load(other / 'running.json')['pid'] != status()['pid']
        layer = load(home / 'disk-layer.json')
        frozen = Path(layer['base'])
        assert layer['mode'] == 'private' and layer['sha256'] == sealed
        assert not marker.exists() and not (home / 'disk-layer.pending.json').exists()
        assert not frozen.samefile(disk) and frozen.stat().st_ino == m.st_ino
        assert hashlib.sha256(frozen.read_bytes()).hexdigest() == sealed
        if os.name == 'posix':
            assert os.getsid(status()['pid']) == status()['pid']
            assert (home / '.qmp' / launch).stat().st_mode & 0o077 == 0
        denied('health', vm_id)
        denied('edit', vm_id, 'work.json', '--if-revision', status()['revision'])
        denied('recover', vm_id)
        run('screenshot', vm_id, '-o', 'screen.png')
        assert (root / 'screen.png').read_bytes().startswith(PNG)
        denied('screenshot', vm_id, '-o', 'screen.png')
        denied('screenshot', vm_id, '-o', 'stale.png', '--if-launch', '0' * 32)
        assert not (root / 'stale.png').exists()
        def read_monitor(index):
            if index % 2:
                run('screenshot', vm_id, '-o', f'concurrent-{index}.png', '--if-launch', launch)
                assert (root / f'concurrent-{index}.png').read_bytes().startswith(PNG)
            else:
                current = status()
                assert current['qmpReady'] and current['launch'] == launch, current['detail']
        # Exceed the small AF_UNIX accept queues on both QEMU platforms.
        with ThreadPoolExecutor(max_workers=16) as pool:
            list(pool.map(read_monitor, range(32)))
        assert status()['launch'] == launch
        print('PASS cold layer handoff, concurrent monitor reads and stale capture denial', flush=True)
        print('PASS real TCG, concurrent starts, persistent QMP and PNG', flush=True)
        binding = home / 'native-launch.json'
        old = load(binding)
        # Losing the legacy record cannot erase positive evidence that the
        # native owner is still alive. Queries and editing must agree.
        running = home / 'running.json'
        displaced = home / 'displaced-test.json'
        running.rename(displaced)
        try:
            unconfirmed = status()
            assert unconfirmed['state'] == 'unknown' and unconfirmed['busy'], unconfirmed['state']
            denied('edit', vm_id, 'work.json', '--if-revision', unconfirmed['revision'])
            denied('start', vm_id)
            denied('recover', vm_id)
            assert load(binding) == old and not running.exists()
        finally:
            displaced.rename(running)
        assert status()['launch'] == launch and status()['qmpReady']
        try:
            write(binding, dict(old, uuid=str(uuid.uuid4())))
            assert status()['state'] == 'unknown'
            denied('stop', vm_id, '--force', '--if-launch', launch)
        finally:
            write(binding, old)
        test = home / 'test-environment.lock'
        test.mkdir()
        record = load(home / 'running.json')
        owner = dict(version=1, location=location(test), pid=record['pid'], identity=record['identity'],
                     phase='active', token=uuid.uuid4().hex, work={'kind': 'idle'})
        try:
            write(test / 'owner.json', owner)
            assert status()['occupancy'] == 'leased' and status()['state'] == 'ready'
            run('screenshot', vm_id, '-o', 'leased.png')
            denied('stop', vm_id, '--force', '--if-launch', launch, code='lease_retained')
            denied('recover', vm_id)
            write(test / 'owner.json', {})
            assert status()['occupancy'] == 'unknown'
            denied('stop', vm_id, '--force')
            denied('recover', vm_id)
        finally:
            (test / 'owner.json').unlink(missing_ok=True)
            test.rmdir()
        peer = load(other / 'running.json')
        if shutdown_timeout:
            # There is no guest OS to acknowledge ACPI. Restart must not
            # silently issue quit, terminate QEMU, or start another generation.
            assert 'still pending' in denied('restart', 'peer', '--if-launch', peer['launch'], code='shutdown_pending')
            pending = run('status', 'peer')
            assert pending['state'] == 'stopping' and pending['qmpReady']
            assert pending['launch'] == peer['launch'] and pending['pid'] == peer['pid']
            print('PASS timed-out restart retained the original live instance', flush=True)
        quit_vm('peer', peer['launch'])
        # Reproduce a lease left by an exited owner. Unfinished work, live SSH
        # children and older guest generations must remain protected.
        retired = dict(owner, pid=peer['pid'], identity=peer['identity'])
        test.mkdir()
        try:
            child = dict(pid=record['pid'], identity=record['identity'])
            for work in (dict(kind='idle', child=child), dict(kind='idle', child=None),
                         dict(kind='native', session=record['session'], user='developer'),
                         dict(kind='native-cleanup', session=peer['session'], user='developer')):
                write(test / 'owner.json', dict(retired, work=work))
                denied('recover', vm_id, '--if-launch', launch)
                assert load(test / 'owner.json')['work'] == work
            write(test / 'owner.json', dict(retired, phase='cleanup-uncertain'))
            denied('recover', vm_id, '--if-launch', launch)
            write(test / 'owner.json', retired)
            denied('stop', vm_id, '--force')
            run('recover', vm_id, '--if-launch', launch)
            assert not test.exists() and status()['occupancy'] == 'idle'
        finally:
            if test.exists():
                (test / 'owner.json').unlink(missing_ok=True)
                test.rmdir()
        assert status()['launch'] == launch
        crash(home, launch)
        for _ in range(50):
            if status()['state'] == 'recovery-required':
                break
            time.sleep(.1)
        assert status()['state'] == 'recovery-required'
        denied('recover', vm_id, '--if-launch', 'a' * 32)
        assert (home / 'running.json').exists()
        run('recover', vm_id, '--if-launch', launch)
        assert status()['state'] == 'stopped' and not (home / 'running.json').exists()
        new = run('start', vm_id)['launch']
        assert launch != new
        denied('stop', vm_id, '--force', '--if-launch', launch, code='launch_changed')
        assert status()['launch'] == new
        if os.name == 'posix':
            with unresponsive(home, new):
                unavailable = status()
                assert unavailable['state'] == 'unknown' and not unavailable['qmpReady']
                denied('stop', vm_id, '--if-launch', new)
                assert load(home / 'running.json')['launch'] == new
                quit_vm(vm_id, new)
            assert status()['state'] == 'stopped'
            print('PASS Linux hung monitor, explicit force and pidfd identity', flush=True)
        else:
            quit_vm(vm_id, new)
        print('PASS scope, ownership, foreign UUID, crash recovery and stale commands', flush=True)

        write(root / 'work.json', dict(profile, acceptance=[str(cli), 'invalid-command'], timeout=3))
        run('edit', vm_id, 'work.json', '--if-revision', status()['revision'])
        assert 'acceptance' in denied('start', vm_id).lower()
        assert status()['state'] == 'stopped'
        assert not any((home / f).exists() for f in ('running.json', 'native-launch.json', 'session.lock'))
        print('PASS failed acceptance rolled back', flush=True)
        write(root / 'work.json', dict(profile, acceptance=[str(cli), 'invalid-command'], timeout=45))
        run('edit', vm_id, 'work.json', '--if-revision', status()['revision'])
        with subprocess.Popen([cli, 'start', vm_id, '--json'], cwd=root, env=env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as launcher:
            try:
                for _ in range(100):
                    if status()['state'] == 'booting' and status()['qmpReady']:
                        break
                    assert launcher.poll() is None
                    time.sleep(.05)
                assert status()['state'] == 'booting'
                assert status()['sshStatus'] == 'starting' and status()['serviceStatus'] == 'disabled'
                interrupted = status()['launch']
                denied('start', vm_id)
                denied('stop', vm_id, '--force')
            finally:
                launcher.kill()
                launcher.wait()
        assert status()['state'] == 'recovery-required'
        assert status()['launcherOwner'] == 'owner-exited'
        denied('recover', vm_id, '--if-launch', interrupted)
        quit_vm(vm_id, interrupted)
        assert status()['state'] == 'stopped'
        print('PASS interrupted launcher retained a controllable, unaccepted generation', flush=True)
        original = frozen.with_name('saved.qcow2')
        frozen.rename(original)
        try:
            denied('start', vm_id)
            assert not (home / 'running.json').exists()
        finally:
            original.rename(frozen)
        assert hashlib.sha256(frozen.read_bytes()).hexdigest() == sealed
        work_clone(root, load(home / 'installation.json'), profile, run, denied)

        base = root / 'base 磁盘,1.raw'
        with base.open('wb') as stream:
            stream.truncate(8 * 1024**2)
        base.chmod(0o400)
        before = hashlib.sha256(base.read_bytes()).digest()
        run('create', '--preset', 'disk', '--name', 'disk', '--format', 'raw', '--image', base,
            '--accelerator', 'tcg', '--memory', '512', '--cpus', '1')
        current = run('start', 'disk')['launch']
        denied('clone', 'disk', 'busy')
        quit_vm('disk', current)
        full = run('clone', 'disk', 'full')
        linked = run('clone', 'disk', 'linked', '--linked')
        assert full['id'] != linked['id'] and linked['mode'] == 'linked' and full['mode'] == 'full'
        disks = Path(env['QEMU_PROFILE_HOME']) / 'disks'
        addresses = set()
        for name in ('full', 'linked'):
            address = run('show', name)['mac_address']
            assert address.startswith('52:54:00:') and address not in addresses
            addresses.add(address)
            assert f'user,model=e1000,mac={address}' in run('plan', name)['args']
            disk = disks / name / 'disk.qcow2'
            info = json.loads(subprocess.check_output(['qemu-img', 'info', '--output=json', disk]))
            assert ('backing-filename' in info) == (name == 'linked')
            assert not disk.samefile(disks / 'disk/disk.qcow2')
            assert not (disk.parent / 'launch.json').exists()
            quit_vm(name, run('start', name)['launch'])
        assert hashlib.sha256(base.read_bytes()).digest() == before
        denied('clone', 'full', 'bad', '--linked')
        denied('clone', 'disk', 'full')
        leaf = disks / 'full/disk.qcow2'
        saved = leaf.with_name('saved.qcow2')
        leaf.rename(saved)
        try:
            assert 'disk missing' in denied('start', 'full')
            assert not leaf.exists()
        finally:
            saved.rename(leaf)
        old = root / 'saved.raw'
        base.rename(old)
        try:
            with base.open('xb') as other_image:
                other_image.truncate(8 * 1024**2)
            for name in ('disk', 'linked'):
                assert 'backing image changed' in denied('start', name)
                assert not (disks / name / 'launch.json').exists()
            quit_vm('full', run('start', 'full')['launch'])
        finally:
            base.unlink(missing_ok=True)
            old.rename(base)
        assert hashlib.sha256(base.read_bytes()).digest() == before
        quit_vm('linked', run('start', 'linked')['launch'])
        base.chmod(0o600)
        print('PASS raw base unchanged, private overlays, full and linked clones', flush=True)
    except BaseException:
        for log in root.glob('**/qemu.log'):
            print(log.read_text(encoding='utf8', errors='replace')[-1500:])
        raise
    finally:
        for item in run('list')['machines']:
            if item['launch'] and item['pid']:
                quit_vm(item['id'], item['launch'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=Path('target/release'))
    parser.add_argument('--archive', type=Path, help='ZIP or artifacts directory with a single ZIP')
    parser.add_argument('--shutdown-timeout', action='store_true', help='Wait for real ACPI timeout')
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='qp2-') as temp:
        root = Path(temp).resolve()
        binary = unpack(options.archive, root) if options.archive else options.bin.resolve()
        verify(binary, root, isolated(root, tools(root)), options.shutdown_timeout)


if __name__ == '__main__':
    main()
