"""Exercise the built NaveMix server against three isolated, loopback-only desks.

Run cargo build --locked, then python3 tests/console_simulation.py.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import queue
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import unittest
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

HOST = "127.0.0.1"
SQ_QUERY = bytes.fromhex("b0 63 40 b0 62 00 b0 60 7f")


class Desk(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(2)
        try:
            if self.server.backend == "ah_sq":
                data = self.rfile.read(9)
                if data == SQ_QUERY:
                    if self.server.reject:
                        return
                    # The desk can use running status, even across TCP reads.
                    self.wfile.write(bytes.fromhex("b0 63 40 62"))
                    self.wfile.write(bytes.fromhex("00 06 76 26 5c"))
                    data = self.rfile.read()
                if data:
                    self.server.writes.put((data + self.rfile.read()).hex(" "))
            elif self.server.backend == "yamaha_rcp":
                line = self.rfile.readline()
                if line == b"devstatus runmode\n":
                    if not self.server.reject:
                        self.wfile.write(b'OK devstatus runmode "normal"\n')
                elif line:
                    self.server.writes.put(line.decode().strip())
                    self.wfile.write(b"NOTIFY set MIXER:Current/InCh/Fader/On 3 0 1\n")
                    self.wfile.write(b"OK set MIXER:Current/InCh/Fader/On 4 0 0\n")
                    self.wfile.write(b'ERROR failed "invalid parameter"\n' if self.server.reject
                                     else b"OK " + line)
            else:
                self.soundcraft()
        except (ConnectionError, TimeoutError):
            pass

    def soundcraft(self):
        line = self.rfile.readline()
        if line != b"GET / HTTP/1.1\r\n":
            if line:
                self.server.writes.put(line.decode().strip())
            return
        headers = {}
        while (line := self.rfile.readline().strip()):
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        if self.server.reject:
            self.wfile.write(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            return
        key = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = base64.b64encode(hashlib.sha1(key).digest())
        self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                         b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")
        hello = b"3:::SETD^i.0.mix^0.5\nSETS^i.0.name^Vox"
        self.wfile.write(bytes([129, len(hello)]) + hello)
        while (frame := self.rfile.read(2)) and frame[0] == 129:
            assert frame[1] & 128 and frame[1] & 127 < 126
            mask = self.rfile.read(4)
            data = self.rfile.read(frame[1] & 127)
            self.server.writes.put(bytes(c ^ mask[i % 4] for i, c in enumerate(data)).decode())


class ConsoleSimulation(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        with socket.socket() as s:
            s.bind((HOST, 0))
            port = s.getsockname()[1]
            self.root = f"http://{HOST}:{port}/api/"
        executable = "navemix.exe" if os.name == "nt" else "navemix"
        binary = os.getenv("NAVEMIX_BIN", str((Path("target/debug") / executable).resolve()))
        proc = subprocess.Popen([binary, "serve", "--provider", "demo", "--backend", "simulated",
                                 "--port", str(port)],
                                env=dict(os.environ, NAVEMIX_HOME=home.name),
                                stdout=subprocess.DEVNULL)
        self.addCleanup(proc.wait, 5)
        self.addCleanup(proc.terminate)
        for _ in range(100):
            try:
                self.api("state")
                return
            except URLError:
                if proc.poll() is not None:
                    self.fail("NaveMix exited during startup")
                time.sleep(0.05)
        self.fail("NaveMix did not start")

    def api(self, path, body=None, status=200):
        req = Request(self.root + path, None if body is None else json.dumps(body).encode(),
                      {"Content-Type": "application/json"})
        try:
            response = urlopen(req, timeout=5)
        except HTTPError as error:
            response = error
        with response:
            payload = json.load(response)
            self.assertEqual(response.status, status, str(payload)[:160])
            return payload

    def connect(self, backend, channels):
        self.desk = socketserver.ThreadingTCPServer((HOST, 0), Desk)
        self.desk.backend = backend
        self.desk.writes = queue.Queue()
        self.desk.reject = False
        threading.Thread(target=self.desk.serve_forever, args=(0.02,), daemon=True).start()
        self.addCleanup(self.desk.server_close)
        self.addCleanup(self.desk.shutdown)
        self.config = dict(backend=backend, host=HOST, port=self.desk.server_address[1],
                           channels=channels, require_connection=True)
        self.assertTrue(self.api("console/test", self.config)["reachable"])
        self.api("console/config", self.config)
        live = self.api("state")["live"]
        self.assertTrue(live["connected"])
        self.assertEqual(live["backend"], backend)
        self.assertEqual(len(live["tracks"]), channels)

    def command(self, cmd, expected=None, status=200, **args):
        self.api("live", dict(cmd=cmd, args=dict({"track_index": 0}, **args)), status)
        if expected is not None:
            for wire in expected if isinstance(expected, list) else [expected]:
                self.assertEqual(self.desk.writes.get(timeout=1), wire)

    def wait_connected(self, expected):
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            if self.api("state")["live"]["connected"] == expected:
                return
            time.sleep(0.2)
        self.fail(f"Connection state never became {expected}")

    def check_failure(self):
        self.command("set_output", status=400, type="Ext. Out", channel="3/4")
        self.desk.reject = True
        self.assertFalse(self.api("console/test", self.config)["reachable"])
        self.api("console/config", dict(self.config, channels=1), 503)
        self.assertEqual(len(self.api("state")["live"]["tracks"]), self.config["channels"])
        self.assertEqual(self.api("state")["live"]["backend"], self.desk.backend)
        self.wait_connected(False)
        self.desk.reject = False
        self.wait_connected(True)
        self.assertTrue(self.desk.writes.empty())
        # After automatic recovery the first new move must reach the same desk.
        unmute = {
            "yamaha_rcp": "set MIXER:Current/InCh/Fader/On 0 0 1",
            "ah_sq": "b0 63 00 b0 62 00 b0 06 00 b0 26 00",
            "soundcraft_ui": "3:::SETD^i.0.mute^0",
        }
        self.command("set_mute", unmute[self.desk.backend], on=False)
        self.assertFalse(self.api("state")["live"]["tracks"][0]["mute"])

    def test_yamaha_ql(self):
        self.connect("yamaha_rcp", 32)
        for channel in range(32):
            self.command("set_volume", f"set MIXER:Current/InCh/Fader/Level {channel} 0 -600",
                         track_index=channel, db=-6)
        self.command("set_mute", "set MIXER:Current/InCh/Fader/On 0 0 0", on=True)
        self.command("fire_scene", "ssrecall_ex MIXER:Lib/Scene 2", scene_index=1)
        self.desk.reject = True
        self.command("set_mute", "set MIXER:Current/InCh/Fader/On 0 0 1", on=False, status=400)
        self.assertTrue(self.api("state")["live"]["tracks"][0]["mute"])
        self.desk.reject = False
        self.command("set_pan", "set MIXER:Current/Mix/ToSt/Pan 0 0 -63", is_return=True, pan=-1)
        self.command("set_send", "set MIXER:Current/InCh/ToMix/Level 0 1 -1200", return_index=1, db=-12)
        self.command("set_volume", status=400, track_index=2, is_return=True, db=0)
        self.command("set_eq_band", status=400, band=8, gain_db=5)
        self.assertTrue(self.desk.writes.empty())
        self.check_failure()

    def test_allen_heath_sq(self):
        self.connect("ah_sq", 48)
        for channel in range(48):
            wire = f"b0 63 40 b0 62 {channel:02x} b0 06 76 b0 26 5c"
            self.command("set_volume", wire, track_index=channel, db=0)
        self.command("fire_scene", "b0 00 00 c0 01", scene_index=1)
        self.command("set_mute", "b0 63 00 b0 62 2f b0 06 00 b0 26 01", track_index=47, on=True)
        self.command("set_mute", "b0 63 00 b0 62 3c b0 06 00 b0 26 00", is_return=True, on=False)
        self.command("set_pan", "b0 63 50 b0 62 3d b0 06 3f b0 26 7f", track_index=1, is_return=True, pan=0)
        self.command("set_send", "b0 63 4d b0 62 51 b0 06 76 b0 26 5c", track_index=47, return_index=1, db=0)
        self.command("set_volume", "b0 63 40 b0 62 3c b0 06 71 b0 26 14", is_return=True, db=-6)
        self.desk.reject = True
        self.command("set_mute", status=503, on=True)
        self.assertFalse(self.api("state")["live"]["tracks"][0]["mute"])
        self.desk.reject = False
        self.command("set_volume", status=400, track_index=256, db=0)
        self.command("set_send", status=400, return_index=2, db=0)
        self.command("set_solo", status=400, on=True)
        self.command("set_eq_band", status=400, band=1, gain_db=3)
        self.assertTrue(self.desk.writes.empty())
        self.check_failure()

    def test_soundcraft_ui24r(self):
        self.connect("soundcraft_ui", 24)
        self.command("fire_scene", "3:::LOADSNAPSHOT^Default^Worship", scene_index=1)
        for channel in range(24):
            self.command("set_volume", f"3:::SETD^i.{channel}.mix^0.6127", track_index=channel, db=-6)
        self.command("set_mute", "3:::SETD^f.0.mute^1", is_return=True, on=True)
        self.command("set_pan", "3:::SETD^f.1.pan^0.2500", track_index=1, is_return=True, pan=-0.5)
        for db, value in [(-70, "0.0000"), (-20, "0.3765"), (-6, "0.6127"), (0, "0.7647"), (10, "1.0000")]:
            self.command("set_volume", f"3:::SETD^i.0.mix^{value}", db=db)
        self.command("set_send", "3:::SETD^i.0.fx.1.value^0.3765", return_index=1, db=-20)
        self.command("set_eq_band", ["3:::SETD^i.0.eq.b3.freq^0.65738038",
                                     "3:::SETD^i.0.eq.b3.q^0.64674266",
                                     "3:::SETD^i.0.eq.b3.gain^0.42500000"],
                     band=3, type="bell", freq_hz=2000, q=2, gain_db=-3)
        self.command("set_eq_band", status=400, band=5, gain_db=3)
        self.command("set_eq_band", status=400, band=1, type="low cut", freq_hz=100)
        self.desk.reject = True
        self.command("set_solo", status=503, on=True)
        self.assertFalse(self.api("state")["live"]["tracks"][0]["solo"])
        self.desk.reject = False
        self.command("set_volume", status=400, track_index=24, db=0)
        self.command("set_mute", status=400, track_index=2, is_return=True, on=True)
        self.assertTrue(self.desk.writes.empty())
        self.check_failure()


if __name__ == "__main__":
    unittest.main(verbosity=2)
