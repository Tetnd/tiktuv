import asyncio, json, socket, os
from types import SimpleNamespace
from tiktuv import single_instance as si

def test_restores_missing_lock_only_when_listening(tmp_path):
    s = socket.socket(); s.bind(("127.0.0.1", 0)); s.listen(); port = s.getsockname()[1]
    settings = SimpleNamespace(data_dir=tmp_path, port=port, auth_token="tok")
    async def run():
        t = asyncio.create_task(si.keep_lock(settings, interval=0.05))
        await asyncio.sleep(0.4); t.cancel()
    asyncio.run(run())
    data = json.loads((tmp_path / "instance.lock").read_text())
    assert data == {"pid": os.getpid(), "port": port, "token": "tok"}

def test_does_not_write_when_not_listening(tmp_path):
    s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]  # bound, never listening
    settings = SimpleNamespace(data_dir=tmp_path, port=port, auth_token="tok")
    async def run():
        t = asyncio.create_task(si.keep_lock(settings, interval=0.05))
        await asyncio.sleep(0.3); t.cancel()
    asyncio.run(run())
    assert not (tmp_path / "instance.lock").exists()
