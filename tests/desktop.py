# /// script
# requires-python = ">=3.10"
# dependencies = ["playwright==1.62.0", "psutil==7.2.2", "pywinauto==0.6.9"]
# ///
"""Exercise the built Windows app on an isolated, disposable library and QEMU disk."""
import argparse
import json
import os
from pathlib import Path
import socket
import shutil
import native
import subprocess
import tempfile
import time
import psutil
from pywinauto import Application, win32defines
from urllib.request import build_opener, ProxyHandler

from playwright.sync_api import expect, sync_playwright


def browser_endpoint(process, port):
    opener = build_opener(ProxyHandler({}))
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f'Application exited with {process.returncode}')
        try:
            with opener.open(f'http://127.0.0.1:{port}/json/version', timeout=1) as response:
                return json.load(response)['webSocketDebuggerUrl']
        except OSError:
            time.sleep(.1)
    raise TimeoutError('Local test WebView2 not available')


def main(binary, output, standalone):
    gui = binary / 'qemu-profile-gui.exe'
    cli = binary / 'qemu-profile.exe'
    with tempfile.TemporaryDirectory(prefix='qp2-') as base:
        root = Path(base).resolve()
        env = dict(os.environ, QEMU_PROFILE_HOME=str(root / 'lib'),
                   QEMU_GUESTS_REGISTRY_DIR=str(root / 'reg'), QEMU_ALPINE_BASE_DIR=str(root / 'alpine'),
                   WEBVIEW2_USER_DATA_FOLDER=str(root / 'webview'))
        if standalone:
            binary = root / 'standalone'
            binary.mkdir()
            cli, gui = (Path(shutil.copy2(program, binary)) for program in (cli, gui))
            env = native.isolated(root, native.tools(root))
            # WebView2 resolves its OS runtime through the Windows user profile.
            # Isolate the data store and every VM path independently.
            env['USERPROFILE'] = os.environ['USERPROFILE']
            env['WEBVIEW2_USER_DATA_FOLDER'] = str(root / 'webview')
        env['QEMU_PROFILE_JOB_LIFETIME'] = 'inherit'

        def run(*args):
            return subprocess.check_output([cli, *args], env=env, cwd=base, timeout=30)
        if standalone:
            doctor = json.loads(run('doctor', '--json'))
            assert not any(doctor[k] for k in ('python', 'bash', 'runtime'))
        for preset, name in [('windows', 'windows-dev'), ('ubuntu', 'ubuntu-server'), ('macos-kvm', 'macos-lab')]:
            run('create', '--preset', preset, '--name', name)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = f'--remote-debugging-port={port}'
        process = subprocess.Popen([gui], cwd=base, env=env)
        with sync_playwright() as pw:
            try:
                browser = pw.chromium.connect_over_cdp(browser_endpoint(process, port))
                ctx = browser.contexts[0]
                page = ctx.pages[0] if ctx.pages else ctx.wait_for_event('page', timeout=10000)
                page.set_default_timeout(12000)
                errors = []
                page.on('pageerror', lambda e: errors.append(str(e)))

                def snap(name):
                    if output:
                        output.mkdir(exist_ok=True, parents=True)
                        page.screenshot(path=output / (name + '.png'))
                def click(name):
                    page.get_by_role('button', name=name, exact=True).click()

                expect(page.get_by_text('ubuntu-server', exact=True)).to_be_visible()
                snap('library')
                click('新建虚拟机')
                snap('presets')
                page.get_by_role('region', name='容器后端预设').get_by_role('button', name='Alpine Docker').click()
                expect(page.get_by_label('虚拟机名称')).to_have_value('alpine-docker')
                expect(page.get_by_label('结束端口')).to_have_value('auto')
                snap('backend-editor')
                click('检查配置')
                expect(page.get_by_text('20000 – 20127', exact=True)).to_be_visible()
                click('保存配置')
                expect(page.get_by_role('heading', name='alpine-docker')).to_be_visible()
                expect(page.get_by_title('复制 Docker API 地址')).to_be_visible()
                expect(page.get_by_text('虚拟机画面', exact=True)).to_have_count(0)
                expect(page.get_by_text('20000 – 20127', exact=True)).to_be_visible()
                if output:
                    expect(page.get_by_role('status')).to_have_count(0, timeout=6000)
                snap('backend-details')
                click('返回虚拟机')
                backend = page.get_by_role('region', name='容器后端', exact=True)
                expect(backend.get_by_role('article')).to_have_count(1)
                expect(page.get_by_role('region', name='工作虚拟机', exact=True).get_by_role('article')).to_have_count(3)
                snap('backend-overview')
                click('列表视图')
                expect(backend.get_by_role('button', name='管理后端')).to_be_visible()
                snap('backend-list')
                click('卡片视图')
                width, height = page.evaluate('() => [innerWidth,innerHeight]')
                page.set_viewport_size({'width': 820, 'height': 600})
                assert page.locator('main').evaluate('(e) => e.scrollWidth <= e.clientWidth')
                snap('backend-narrow')
                page.set_viewport_size({'width': width, 'height': height})
                click('新建虚拟机')
                page.get_by_role('button', name='QEMU · QCOW2 / RAW').click()
                page.get_by_label('虚拟机名称').fill('smoke')
                page.get_by_label('内存（MiB）').fill('512')
                page.get_by_label('磁盘大小').fill('64M')
                click('编辑 JSON')
                assert json.loads(page.get_by_label('原始 JSON').input_value())['name'] == 'smoke'
                click('表单模式')
                snap('editor')
                click('检查配置')
                click('保存配置')
                expect(page.get_by_role('heading', name='smoke')).to_be_visible()
                click('编辑配置')
                page.get_by_label('处理器（核）').fill('1')
                click('检查配置')
                click('保存配置')
                expect(page.get_by_text('1 vCPU', exact=True)).to_be_visible()
                click('启动')
                click('确认启动')
                img = page.get_by_alt_text('smoke 当前画面')
                expect(img).to_be_visible(timeout=25000)
                expect(img).to_have_js_property('complete', True)
                assert img.evaluate('(i) => i.naturalWidth') > 0
                stamp = page.locator('.live')
                expect(stamp).not_to_have_text(stamp.inner_text(), timeout=8000)
                snap('screen')
                click('返回虚拟机')
                snap('running')
                click('列表视图')
                page.get_by_role('searchbox').fill('smoke')
                expect(page.get_by_role('article')).to_have_count(1)
                click('smoke')
                click('强制退出')
                click('确认强制退出')
                expect(page.get_by_text('已停止', exact=True)).to_be_visible()
                click('克隆')
                expect(page.get_by_label('新虚拟机名称')).to_have_value('smoke-copy')
                click('确认克隆')
                expect(page.get_by_role('heading', name='smoke-copy')).to_be_visible(timeout=20000)
                assert json.loads(run('status', 'smoke-copy'))['diskPresent']
                # Use the OS picker owned by this test process. No system-wide input.
                source = root / 'source.json'
                source.write_text(json.dumps({'name': 'imported', 'os': 'ubuntu', 'ssh_port': 25432,
                    'state_dir': 'fixture', 'access_key': 'local-key', 'base_image': 'test.img'}))
                click('导入配置')
                app = Application(backend='win32').connect(process=process.pid)
                picker = app.window(class_name='#32770')
                picker.wait('visible', timeout=8)
                edit = picker.child_window(class_name='ComboBox', control_id=1148).child_window(class_name='Edit')
                edit.wait('visible enabled', timeout=6)
                edit.set_edit_text(str(source))
                assert edit.window_text() == str(source)
                # Invoke this dialog's Open button without relying on pointer coordinates.
                submit = picker.child_window(control_id=1, class_name='Button')
                submit.wait('visible enabled', timeout=3)
                submit.post_message(win32defines.BM_CLICK)
                picker.wait_not('visible', timeout=6)
                expect(page.get_by_label('虚拟机名称')).to_have_value('imported')
                click('检查配置')
                click('保存配置')
                expect(page.get_by_role('heading', name='imported')).to_be_visible()
                assert not (root / 'fixture').exists()
                # Keep the fixture synthetic. Real operating system readiness
                # is a separate test and requires an approved template.
                home, _ = native.fixture(root, 'work', cli)
                run('import', 'work.json')
                click('返回虚拟机')
                page.get_by_role('searchbox').fill('work')
                click('刷新状态')
                click('work')
                expect(page.get_by_text('Rust 原生', exact=True)).to_be_visible()
                expect(page.get_by_text('无活动租约', exact=True)).to_be_visible()
                click('启动计划')
                expect(page.get_by_role('dialog')).to_contain_text('-qmp')
                page.get_by_role('dialog').get_by_title('关闭').click()
                click('启动')
                click('确认启动')
                img = page.get_by_alt_text('work 当前画面')
                expect(img).to_be_visible(timeout=25000)
                expect(page.get_by_role('button', name='核验服务')).to_be_enabled(timeout=10000)
                page.get_by_title('刷新画面').click()
                expect(stamp).not_to_have_text(stamp.inner_text(), timeout=8000)
                snap('native-work')
                page.get_by_title('全屏', exact=True).click()
                expect(page.locator(':fullscreen')).to_have_count(1)
                page.get_by_title('全屏', exact=True).click()
                expect(page.locator(':fullscreen')).to_have_count(0)
                page.get_by_title('保存截图').click()
                picker = app.window(class_name='#32770')
                picker.wait('visible', timeout=8)
                edit = picker.child_window(class_name='Edit', control_id=1001)
                edit.wait('visible enabled', timeout=6)
                saved = root / 'exported.png'
                edit.set_edit_text(str(saved))
                picker.child_window(control_id=1, class_name='Button').post_message(win32defines.BM_CLICK)
                picker.wait_not('visible', timeout=8)
                for _ in range(50):
                    if saved.exists() and saved.stat().st_size:
                        break
                    time.sleep(.1)
                assert saved.read_bytes().startswith(native.PNG)
                click('强制退出')
                expect(page.get_by_role('dialog')).to_contain_text('未保存的更改可能丢失')
                snap('native-confirm')
                click('取消')
                click('核验服务')
                expect(page.get_by_text('Missing pinned SSH host key', exact=False)).to_be_visible()
                snap('native-error')
                live = json.loads(run('status', 'work'))
                assert live['state'] == 'ready'
                native.crash(home, live['launch'])
                click('刷新状态')
                expect(page.get_by_text('待恢复', exact=True)).to_be_visible()
                snap('native-recover')
                click('恢复')
                click('确认恢复')
                expect(page.get_by_text('已停止', exact=True)).to_be_visible()
                click('启动')
                click('确认启动')
                expect(img).to_be_visible(timeout=25000)
                expect(page.get_by_role('button', name='关机', exact=True)).to_be_enabled(timeout=15000)
                new = json.loads(run('status', 'work'))
                assert new['launch'] != live['launch']
                assert not errors, errors
                browser.close()
                app.top_window().post_message(win32defines.WM_CLOSE)
                process.wait(timeout=12)
                again = json.loads(run('status', 'work'))
                assert again['state'] == 'ready' and again['launch'] == new['launch']
                assert run('screenshot', 'work', '-o', '-').startswith(native.PNG)
                print('PASS: Tauri lifecycle, clone, PNG export, fullscreen, service errors, recovery and GUI exit')
            except BaseException:
                if 'page' in locals() and not page.is_closed():
                    print(page.locator('body').inner_text()[-1100:])
                    snap('failure')
                raise
            finally:
                subprocesses = []
                if process.poll() is None:
                    subprocesses = psutil.Process(process.pid).children(recursive=True)
                    process.terminate()
                process.wait(timeout=10)
                psutil.wait_procs([p for p in subprocesses if p.is_running() and p.name().lower() == 'msedgewebview2.exe'], timeout=10)
                for item in json.loads(run('list', '--json'))['machines']:
                    if item['name'] in ('work', 'smoke') and item['launch'] and item['pid']:
                        run('stop', item['name'], '--if-launch', item['launch'], '--force')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=Path('target/release'))
    parser.add_argument('--output', type=Path)
    parser.add_argument('--standalone', action='store_true')
    options = parser.parse_args()
    main(options.bin.resolve(), options.output, options.standalone)
