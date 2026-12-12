"""HolySoundLink — Ableton Live 12 Control Surface Remote Script.

Runs strictly on Live's main thread inside update_display() (~10 Hz) with a
non-blocking loopback TCP server on 127.0.0.1:9877.
"""

from __future__ import annotations

import json
import re
import socket

try:
    from _Framework.ControlSurface import ControlSurface  # type: ignore
except ImportError:  # Allow syntax/unit inspection outside Ableton Live
    class ControlSurface:  # type: ignore
        def __init__(self, c_instance=None):
            self._c_instance = c_instance

        def song(self):
            raise RuntimeError("Not running inside Ableton Live")

        def application(self):
            raise RuntimeError("Not running inside Ableton Live")

        def log_message(self, msg):
            pass

        def disconnect(self):
            pass


HOST = "127.0.0.1"
PORT = 9877
_NUM_RE = re.compile(r"([+-]?\d+(?:\.\d+)?)\s*(kHz|Hz|dB|%|s|ms)?", re.I)


def _parse_db(text):
    token = text.strip().split()[0].replace("\u2212", "-")
    if token.lower() in ("-inf", "-\u221e", "inf"):
        return float("-inf")
    return float(token)


def _parse_number(text):
    norm = text.replace("\u2212", "-").strip()
    m = _NUM_RE.search(norm)
    if not m:
        return 0.0
    val = float(m.group(1))
    unit = (m.group(2) or "").lower()
    if unit == "khz":
        return val * 1000.0
    if unit == "ms":
        return val / 1000.0
    return val


def _set_by_display(param, target, parser=_parse_number, steps=36):
    """Binary-search Live's own str_for_value() so Live remains the single source of truth for scaling."""
    lo, hi = float(param.min), float(param.max)
    if target <= parser(param.str_for_value(lo)):
        param.value = lo
        return param.str_for_value(param.value)
    if target >= parser(param.str_for_value(hi)):
        param.value = hi
        return param.str_for_value(param.value)
    for _ in range(steps):
        mid = 0.5 * (lo + hi)
        if parser(param.str_for_value(mid)) < target:
            lo = mid
        else:
            hi = mid
    param.value = hi
    return param.str_for_value(param.value)


def _set_db(param, db):
    return _set_by_display(param, float(db), parser=_parse_db, steps=40)


class _MeterWindow:
    def __init__(self):
        self.reset(0, 0)

    def reset(self, n_tracks, n_returns):
        self.n_tracks = n_tracks
        self.n_returns = n_returns
        self.tracks = [[0.0, 0.0, 0] for _ in range(n_tracks)]  # peak, sum, count
        self.returns = [[0.0, 0.0, 0] for _ in range(n_returns)]
        self.master = [0.0, 0.0, 0]
        self.ticks = 0

    def sample(self, song):
        tracks = list(song.tracks)
        returns = list(song.return_tracks)
        if len(tracks) != self.n_tracks or len(returns) != self.n_returns:
            self.reset(len(tracks), len(returns))
        self.ticks += 1
        for i, tr in enumerate(tracks):
            if getattr(tr, "has_audio_output", False):
                lvl = max(float(getattr(tr, "output_meter_left", 0.0)), float(getattr(tr, "output_meter_right", 0.0)))
                row = self.tracks[i]
                row[0] = max(row[0], lvl)
                row[1] += lvl
                row[2] += 1
        for i, ret in enumerate(returns):
            lvl = max(float(getattr(ret, "output_meter_left", 0.0)), float(getattr(ret, "output_meter_right", 0.0)))
            row = self.returns[i]
            row[0] = max(row[0], lvl)
            row[1] += lvl
            row[2] += 1
        m = song.master_track
        mlvl = max(float(getattr(m, "output_meter_left", 0.0)), float(getattr(m, "output_meter_right", 0.0)))
        self.master[0] = max(self.master[0], mlvl)
        self.master[1] += mlvl
        self.master[2] += 1


class HolySoundLink(ControlSurface):
    """Main-thread JSON-over-TCP Control Surface bridge for HolySound."""

    def __init__(self, c_instance):
        super().__init__(c_instance)
        self._server = None
        self._clients = {}  # sock -> {"in": bytearray, "out": bytearray}
        self._meters_listen = _MeterWindow()
        self._meters_snap = _MeterWindow()
        self._meters_live = _MeterWindow()
        self._open_socket()

    def _open_socket(self):
        try:
            srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            srv.bind((HOST, PORT))
            srv.listen(4)
            srv.setblocking(False)
            self._server = srv
            self.log_message(f"HolySoundLink: listening on {HOST}:{PORT}")
        except OSError as exc:
            self.log_message(f"HolySoundLink: failed to bind socket: {exc}")
            self._server = None

    def disconnect(self):
        for sock in list(self._clients):
            try:
                sock.close()
            except OSError:
                pass
        self._clients.clear()
        if self._server is not None:
            try:
                self._server.close()
            except OSError:
                pass
            self._server = None
        super().disconnect()

    def update_display(self):
        """Called by Ableton Live on the main thread roughly 10 times per second."""
        song = self.song()
        self._meters_listen.sample(song)
        self._meters_snap.sample(song)
        self._meters_live.sample(song)
        self._accept_clients()
        self._service_clients()
        self._flush_clients()

    def _accept_clients(self):
        if self._server is None:
            return
        while True:
            try:
                conn, _addr = self._server.accept()
                conn.setblocking(False)
                self._clients[conn] = {"in": bytearray(), "out": bytearray()}
            except BlockingIOError:
                break
            except OSError:
                break

    def _service_clients(self):
        for sock in list(self._clients):
            bufs = self._clients[sock]
            try:
                chunk = sock.recv(4096)
                if not chunk:
                    self._drop_client(sock)
                    continue
                bufs["in"].extend(chunk)
            except BlockingIOError:
                pass
            except OSError:
                self._drop_client(sock)
                continue

            while b"\n" in bufs["in"]:
                nl = bufs["in"].index(b"\n")
                raw_line = bytes(bufs["in"][:nl]).strip()
                del bufs["in"][: nl + 1]
                if not raw_line:
                    continue
                reply = self._handle_line(raw_line)
                bufs["out"].extend((json.dumps(reply) + "\n").encode("utf-8"))

    def _flush_clients(self):
        for sock in list(self._clients):
            out = self._clients[sock]["out"]
            if not out:
                continue
            try:
                sent = sock.send(out)
                del out[:sent]
            except BlockingIOError:
                pass
            except OSError:
                self._drop_client(sock)

    def _drop_client(self, sock):
        self._clients.pop(sock, None)
        try:
            sock.close()
        except OSError:
            pass

    def _handle_line(self, raw_line):
        try:
            req = json.loads(raw_line.decode("utf-8"))
        except Exception as exc:
            return {"ok": False, "error": f"bad json: {exc}"}
        cmd = req.get("cmd")
        args = req.get("args") or {}
        fn = COMMANDS.get(cmd)
        if fn is None:
            return {"ok": False, "error": f"unknown cmd: {cmd}"}
        try:
            return {"ok": True, "result": fn(self, **args)}
        except Exception as exc:
            return {"ok": False, "error": str(exc)}

    def _track(self, track_index, is_return=False):
        seq = self.song().return_tracks if is_return else self.song().tracks
        return seq[int(track_index)]

    def _eq_device(self, track):
        for idx, dev in enumerate(track.devices):
            if getattr(dev, "class_name", "") == "Eq8":
                return idx, dev
        return None, None

    def _read_eq(self, track):
        idx, dev = self._eq_device(track)
        if dev is None:
            return None
        params = {p.name: p for p in dev.parameters}
        dev_on = bool(params["Device On"].value) if "Device On" in params else True
        bands = []
        for b in range(1, 9):
            p_on = params.get(f"{b} Filter On A")
            p_ty = params.get(f"{b} Filter Type A")
            p_fr = params.get(f"{b} Frequency A")
            p_ga = params.get(f"{b} Gain A")
            p_q = params.get(f"{b} Q A")
            bands.append(
                {
                    "band": b,
                    "on": bool(p_on.value) if p_on else False,
                    "type": p_ty.str_for_value(p_ty.value) if p_ty else "Bell",
                    "freq_hz": _parse_number(p_fr.str_for_value(p_fr.value)) if p_fr else 1000.0,
                    "gain_db": _parse_number(p_ga.str_for_value(p_ga.value)) if p_ga else 0.0,
                    "q": _parse_number(p_q.str_for_value(p_q.value)) if p_q else 0.71,
                }
            )
        return {"device_index": idx, "on": dev_on, "bands": bands}


# --- Command Handlers ---

def cmd_ping(link):
    return "pong"


def cmd_get_snapshot(link):
    song = link.song()
    mon_names = {0: "in", 1: "auto", 2: "off"}
    tracks = []
    for i, tr in enumerate(song.tracks):
        m = tr.mixer_device
        vol_db = _parse_db(m.volume.str_for_value(m.volume.value))
        sends = []
        for si, sp in enumerate(m.sends):
            rname = song.return_tracks[si].name if si < len(song.return_tracks) else f"Return {si + 1}"
            sdb = _parse_db(sp.str_for_value(sp.value))
            sends.append({"return": rname, "level_db": None if sdb == float("-inf") else sdb})
        clips = []
        for sc_i, slot in enumerate(tr.clip_slots):
            if slot.has_clip and slot.clip:
                c = slot.clip
                clips.append(
                    {
                        "scene_index": sc_i,
                        "name": c.name,
                        "is_audio": bool(getattr(c, "is_audio_clip", False)),
                        "is_playing": bool(c.is_playing),
                        "length": float(c.length),
                        "gain_db": _parse_db(c.gain_display_string) if getattr(c, "is_audio_clip", False) else 0.0,
                        "active": not bool(getattr(c, "muted", False)),
                    }
                )
        mrow = link._meters_snap.tracks[i] if i < len(link._meters_snap.tracks) else [0.0, 0.0, 0]
        tracks.append(
            {
                "index": i,
                "name": tr.name,
                "is_midi": bool(tr.has_midi_input and not tr.has_audio_input),
                "color": int(tr.color),
                "volume_db": None if vol_db == float("-inf") else vol_db,
                "pan_value": float(m.panning.value),
                "mute": bool(tr.mute),
                "solo": bool(tr.solo),
                "arm": bool(getattr(tr, "arm", False)) if getattr(tr, "can_be_armed", False) else False,
                "monitoring": mon_names.get(int(getattr(tr, "current_monitoring_state", 2)), "off"),
                "input": {
                    "type": tr.input_routing_type.display_name,
                    "channel": tr.input_routing_channel.display_name,
                },
                "output": {
                    "type": tr.output_routing_type.display_name,
                    "channel": tr.output_routing_channel.display_name,
                },
                "sends": sends,
                "devices": [d.name for d in tr.devices],
                "eq": link._read_eq(tr),
                "clips": clips,
                "meter": {"peak": round(mrow[0], 3), "average": round(mrow[1] / max(1, mrow[2]), 3)},
            }
        )

    returns = []
    for i, ret in enumerate(song.return_tracks):
        m = ret.mixer_device
        vol_db = _parse_db(m.volume.str_for_value(m.volume.value))
        mrow = link._meters_snap.returns[i] if i < len(link._meters_snap.returns) else [0.0, 0.0, 0]
        returns.append(
            {
                "index": i,
                "name": ret.name,
                "volume_db": None if vol_db == float("-inf") else vol_db,
                "pan_value": float(m.panning.value),
                "mute": bool(ret.mute),
                "solo": bool(ret.solo),
                "output": {
                    "type": ret.output_routing_type.display_name,
                    "channel": ret.output_routing_channel.display_name,
                },
                "devices": [d.name for d in ret.devices],
                "eq": link._read_eq(ret),
                "meter": {"peak": round(mrow[0], 3), "average": round(mrow[1] / max(1, mrow[2]), 3)},
            }
        )

    scenes = []
    for i, sc in enumerate(song.scenes):
        bpm = float(sc.tempo) if getattr(sc, "tempo_enabled", False) else None
        pitches = set()
        for tr in song.tracks:
            if i < len(tr.clip_slots) and tr.clip_slots[i].has_clip:
                c = tr.clip_slots[i].clip
                if getattr(c, "is_audio_clip", False) and int(c.pitch_coarse) != 0:
                    pitches.add(int(c.pitch_coarse))
        transpose = 0 if not pitches else (next(iter(pitches)) if len(pitches) == 1 else None)
        scenes.append({"index": i, "name": sc.name, "tempo": bpm, "transpose": transpose})

    cues = sorted(list(song.cue_points), key=lambda c: float(c.time))
    locators = [{"index": i, "name": c.name, "time": float(c.time)} for i, c in enumerate(cues)]
    ext_outs = [ch.display_name for ch in song.master_track.available_output_routing_channels]
    mm = link._meters_snap.master
    link._meters_snap.reset(len(song.tracks), len(song.return_tracks))

    return {
        "song": {
            "tempo": float(song.tempo),
            "is_playing": bool(song.is_playing),
            "numerator": int(song.signature_numerator),
            "denominator": int(song.signature_denominator),
        },
        "tracks": tracks,
        "returns": returns,
        "master": {
            "volume_db": _parse_db(song.master_track.mixer_device.volume.str_for_value(song.master_track.mixer_device.volume.value)),
            "meter": {"peak": round(mm[0], 3), "average": round(mm[1] / max(1, mm[2]), 3)},
        },
        "scenes": scenes,
        "locators": locators,
        "ext_outputs": ext_outs,
    }


def cmd_get_live_meters(link):
    if link._meters_live.ticks == 0:
        return {"fresh": False}
    out = {
        "fresh": True,
        "tracks": [{"peak": round(r[0], 3), "average": round(r[1] / max(1, r[2]), 3), "clipping": r[0] >= 0.99} for r in link._meters_live.tracks],
        "returns": [{"peak": round(r[0], 3), "average": round(r[1] / max(1, r[2]), 3), "clipping": r[0] >= 0.99} for r in link._meters_live.returns],
        "master": {
            "peak": round(link._meters_live.master[0], 3),
            "average": round(link._meters_live.master[1] / max(1, link._meters_live.master[2]), 3),
            "clipping": link._meters_live.master[0] >= 0.99,
        },
    }
    song = link.song()
    link._meters_live.reset(len(song.tracks), len(song.return_tracks))
    return out


def cmd_reset_meters(link):
    song = link.song()
    link._meters_listen.reset(len(song.tracks), len(song.return_tracks))
    return {"reset": True}


def cmd_get_meters(link):
    song = link.song()
    rows = []
    for i, tr in enumerate(song.tracks):
        r = link._meters_listen.tracks[i] if i < len(link._meters_listen.tracks) else [0.0, 0.0, 0]
        rows.append({"kind": "track", "index": i, "name": tr.name, "peak": round(r[0], 3), "average": round(r[1] / max(1, r[2]), 3), "clipping": r[0] >= 0.99})
    mm = link._meters_listen.master
    rows.append({"kind": "master", "index": 0, "name": "Master", "peak": round(mm[0], 3), "average": round(mm[1] / max(1, mm[2]), 3), "clipping": mm[0] >= 0.99})
    return {"tracks": rows}


def cmd_create_audio_track(link, name=None):
    song = link.song()
    tr = song.create_audio_track(-1)
    if name:
        tr.name = str(name)
    # Default new tracks to No Input so playback tracks never accidentally pass live mic 1!
    for rt in tr.available_input_routing_types:
        if rt.display_name.lower() == "no input":
            tr.input_routing_type = rt
            break
    return {"index": len(song.tracks) - 1, "name": tr.name}


def cmd_create_midi_track(link, name=None):
    song = link.song()
    tr = song.create_midi_track(-1)
    if name:
        tr.name = str(name)
    return {"index": len(song.tracks) - 1, "name": tr.name}


def cmd_create_return_track(link, name=None):
    song = link.song()
    ret = song.create_return_track()
    if name:
        ret.name = str(name)
    return {"index": len(song.return_tracks) - 1, "name": ret.name}


def cmd_set_track_name(link, track_index, name, is_return=False):
    tr = link._track(track_index, is_return)
    old = tr.name
    tr.name = str(name)
    return {"index": int(track_index), "old_name": old, "name": tr.name}


def cmd_delete_track(link, track_index, is_return=False):
    song = link.song()
    if is_return:
        song.delete_return_track(int(track_index))
    else:
        song.delete_track(int(track_index))
    return {"index": int(track_index)}


def cmd_set_track_color(link, track_index, rgb, is_return=False):
    tr = link._track(track_index, is_return)
    tr.color = int(rgb)
    return {"index": int(track_index), "color": int(tr.color)}


def cmd_set_volume(link, track_index, db, is_return=False):
    tr = link._track(track_index, is_return)
    return {"volume": _set_db(tr.mixer_device.volume, db)}


def cmd_set_pan(link, track_index, pan, is_return=False):
    tr = link._track(track_index, is_return)
    p = tr.mixer_device.panning
    p.value = max(float(p.min), min(float(p.max), float(pan)))
    return {"pan": p.str_for_value(p.value)}


def cmd_set_mute(link, track_index, on, is_return=False):
    tr = link._track(track_index, is_return)
    tr.mute = bool(on)
    return {"mute": bool(tr.mute)}


def cmd_set_solo(link, track_index, on, is_return=False):
    tr = link._track(track_index, is_return)
    tr.solo = bool(on)
    return {"solo": bool(tr.solo)}


def cmd_set_send(link, track_index, return_index, db, is_return=False):
    tr = link._track(track_index, is_return)
    sp = tr.mixer_device.sends[int(return_index)]
    return {"level": _set_db(sp, db)}


def cmd_set_arm(link, track_index, on):
    tr = link._track(track_index, False)
    if not getattr(tr, "can_be_armed", False):
        raise ValueError(f'Track "{tr.name}" cannot be record-armed.')
    tr.arm = bool(on)
    return {"arm": bool(tr.arm)}


def cmd_set_monitoring(link, track_index, mode):
    tr = link._track(track_index, False)
    table = {"in": 0, "auto": 1, "off": 2}
    if mode not in table:
        raise ValueError("Monitor mode must be 'in', 'auto', or 'off'.")
    tr.current_monitoring_state = table[mode]
    return {"monitoring": mode}


def cmd_set_routing(link, track_index, direction, type_name, channel_name=None, is_return=False):
    tr = link._track(track_index, is_return)
    if direction == "input":
        types = tr.available_input_routing_types
        match = next((t for t in types if t.display_name.lower() == str(type_name).lower()), None)
        if match is None:
            raise LookupError(f"Unknown input type '{type_name}'.")
        tr.input_routing_type = match
        if channel_name:
            ch = next((c for c in tr.available_input_routing_channels if str(channel_name).lower() in c.display_name.lower()), None)
            if ch is None:
                raise LookupError(f"Unknown input channel '{channel_name}'.")
            tr.input_routing_channel = ch
        return {"type": tr.input_routing_type.display_name, "channel": tr.input_routing_channel.display_name}
    types = tr.available_output_routing_types
    match = next((t for t in types if t.display_name.lower() == str(type_name).lower()), None)
    if match is None:
        raise LookupError(f"Unknown output type '{type_name}'.")
    tr.output_routing_type = match
    if channel_name:
        ch = next((c for c in tr.available_output_routing_channels if str(channel_name).lower() in c.display_name.lower()), None)
        if ch is None:
            raise LookupError(f"Unknown output channel '{channel_name}'.")
        tr.output_routing_channel = ch
    return {"type": tr.output_routing_type.display_name, "channel": tr.output_routing_channel.display_name}


def _find_browser_item(browser, device_name, preset=None):
    roots = [browser.audio_effects, browser.midi_effects, browser.instruments]
    target = str(device_name).lower()
    for root in roots:
        for item in root.children:
            if item.name.lower() == target:
                if not preset:
                    return item
                p_low = str(preset).lower().removesuffix(".adv")
                for sub in item.children:
                    if sub.name.lower().removesuffix(".adv") == p_low:
                        return sub
                return item
    raise LookupError(f"No stock device named '{device_name}'.")


def cmd_list_presets(link, device_name):
    item = _find_browser_item(link.application().browser, device_name)
    return sorted(sub.name for sub in item.children if sub.is_loadable)


def cmd_load_device(link, track_index, device_name, preset=None, is_return=False):
    tr = link._track(track_index, is_return)
    browser = link.application().browser
    item = _find_browser_item(browser, device_name, preset)
    link.song().view.selected_track = tr
    browser.load_item(item)
    return {"device": device_name, "preset": preset}


def cmd_list_devices(link, track_index, is_return=False):
    tr = link._track(track_index, is_return)
    return [{"index": i, "name": d.name, "class_name": getattr(d, "class_name", "")} for i, d in enumerate(tr.devices)]


def cmd_delete_device(link, track_index, device_index, is_return=False):
    tr = link._track(track_index, is_return)
    name = tr.devices[int(device_index)].name
    tr.delete_device(int(device_index))
    return {"removed": name}


def cmd_set_effect_macro(link, track_index, device_name, macro_name, value, is_return=False):
    """Safe named parameter control for Reverb (decay_s, dry_wet_pct) and Delay (feedback_pct, dry_wet_pct)."""
    tr = link._track(track_index, is_return)
    dev = next((d for d in reversed(tr.devices) if d.name.lower() == str(device_name).lower()), None)
    if dev is None:
        raise LookupError(f"No '{device_name}' loaded on '{tr.name}'.")
    params = {p.name.lower(): p for p in dev.parameters}
    alias = {
        "dry_wet_pct": ("dry/wet", "dry/wet"),
        "decay_s": ("decay time", "decay"),
        "feedback_pct": ("feedback",),
    }
    candidates = alias.get(macro_name, (macro_name.lower(),))
    param = next((params[c] for c in candidates if c in params), None)
    if param is None:
        raise LookupError(f"Macro '{macro_name}' is not exposed on '{dev.name}'.")
    disp = _set_by_display(param, float(value))
    return {"device": dev.name, "macro": macro_name, "display": disp}


def cmd_set_eq_band(link, track_index, band, on=None, type_index=None, freq_hz=None, gain_db=None, q=None, is_return=False):
    tr = link._track(track_index, is_return)
    _, dev = link._eq_device(tr)
    if dev is None:
        cmd_load_device(link, track_index, "EQ Eight", is_return=is_return)
        _, dev = link._eq_device(tr)
    params = {p.name: p for p in dev.parameters}
    b = int(band)
    if on is not None and f"{b} Filter On A" in params:
        params[f"{b} Filter On A"].value = 1.0 if on else 0.0
    if type_index is not None and f"{b} Filter Type A" in params:
        p = params[f"{b} Filter Type A"]
        p.value = max(float(p.min), min(float(p.max), float(type_index)))
    if freq_hz is not None and f"{b} Frequency A" in params:
        _set_by_display(params[f"{b} Frequency A"], float(freq_hz))
    if gain_db is not None and f"{b} Gain A" in params:
        _set_by_display(params[f"{b} Gain A"], float(gain_db))
    if q is not None and f"{b} Q A" in params:
        _set_by_display(params[f"{b} Q A"], float(q))
    return link._read_eq(tr)


def cmd_reset_eq(link, track_index, is_return=False):
    tr = link._track(track_index, is_return)
    _, dev = link._eq_device(tr)
    if dev is None:
        return {"eq": None}
    params = {p.name: p for p in dev.parameters}
    for b in range(1, 9):
        if f"{b} Filter On A" in params:
            params[f"{b} Filter On A"].value = 0.0
        if f"{b} Gain A" in params:
            _set_by_display(params[f"{b} Gain A"], 0.0)
    return {"eq": link._read_eq(tr)}


def cmd_set_tempo(link, bpm):
    link.song().tempo = float(bpm)
    return {"tempo": float(link.song().tempo)}


def cmd_play(link):
    link.song().start_playing()
    return {"is_playing": True}


def cmd_stop(link):
    link.song().stop_playing()
    return {"is_playing": False}


def cmd_create_scene(link, name=None, bpm=None, index=None):
    song = link.song()
    idx = len(song.scenes) if index is None else max(0, min(len(song.scenes), int(index)))
    sc = song.create_scene(idx)
    if name:
        sc.name = str(name)
    if bpm is not None and hasattr(sc, "tempo"):
        sc.tempo = float(bpm)
        if hasattr(sc, "tempo_enabled"):
            sc.tempo_enabled = True
    return {"index": idx, "name": sc.name, "bpm": bpm}


def cmd_set_scene(link, scene_index, name=None, bpm=None):
    sc = link.song().scenes[int(scene_index)]
    if name is not None:
        sc.name = str(name)
    if bpm is not None and hasattr(sc, "tempo"):
        sc.tempo = float(bpm)
        if hasattr(sc, "tempo_enabled"):
            sc.tempo_enabled = True
    return {"index": int(scene_index), "name": sc.name}


def cmd_delete_scene(link, scene_index):
    link.song().delete_scene(int(scene_index))
    return {"index": int(scene_index)}


def cmd_fire_scene(link, scene_index):
    sc = link.song().scenes[int(scene_index)]
    sc.fire()
    return {"scene_index": int(scene_index), "name": sc.name}


def cmd_next_scene(link):
    song = link.song()
    scenes = list(song.scenes)
    if not scenes:
        raise ValueError("No songs in set.")
    sel = song.view.selected_scene
    cur = scenes.index(sel) if sel in scenes else -1
    nxt = (cur + 1) % len(scenes)
    song.view.selected_scene = scenes[nxt]
    scenes[nxt].fire()
    return {"scene_index": nxt, "name": scenes[nxt].name}


def cmd_transpose_song(link, scene_index, semitones, skip_tracks=None):
    song = link.song()
    sc = song.scenes[int(scene_index)]
    semi = int(semitones)
    skip = set(int(x) for x in (skip_tracks or []))
    bpm = float(sc.tempo) if getattr(sc, "tempo_enabled", False) else float(song.tempo)
    shifted = 0
    kept = 0
    for ti, tr in enumerate(song.tracks):
        if int(scene_index) >= len(tr.clip_slots):
            continue
        slot = tr.clip_slots[int(scene_index)]
        if not slot.has_clip or not getattr(slot.clip, "is_audio_clip", False):
            continue
        clip = slot.clip
        if ti in skip:
            clip.pitch_coarse = 0
            clip.warping = False
            kept += 1
        elif semi == 0:
            clip.pitch_coarse = 0
            clip.warping = False
            shifted += 1
        else:
            clip.warping = True
            clip.warp_mode = 6  # Complex Pro
            clip.pitch_coarse = semi
            shifted += 1
    return {"scene": sc.name, "semitones": semi, "clips": shifted, "kept": kept, "bpm": bpm}


def cmd_import_audio(link, track_index, scene_index, file_path, name=None, gain_db=None):
    tr = link._track(track_index, False)
    slot = tr.clip_slots[int(scene_index)]
    slot.create_clip(4.0) if not hasattr(slot, "create_audio_clip") else slot.create_audio_clip(str(file_path))
    clip = slot.clip
    if name:
        clip.name = str(name)
    clip.warping = False
    clip.looping = False
    if gain_db is not None and hasattr(clip, "gain"):
        _set_by_display(clip, float(gain_db), parser=_parse_db)
    return {"name": clip.name}


def cmd_set_clip_gain(link, track_index, scene_index, db):
    clip = link._track(track_index, False).clip_slots[int(scene_index)].clip
    if clip is None:
        raise LookupError("Empty clip slot.")
    # Bisect clip.gain 0..1 using clip.gain_display_string
    lo, hi = 0.0, 1.0
    for _ in range(30):
        mid = 0.5 * (lo + hi)
        clip.gain = mid
        if _parse_db(clip.gain_display_string) < float(db):
            lo = mid
        else:
            hi = mid
    clip.gain = hi
    return {"gain": clip.gain_display_string}


def cmd_set_clip_active(link, track_index, scene_index, on):
    clip = link._track(track_index, False).clip_slots[int(scene_index)].clip
    if clip is None:
        raise LookupError("Empty clip slot.")
    clip.muted = not bool(on)
    return {"active": bool(on)}


def cmd_delete_clip(link, track_index, scene_index):
    slot = link._track(track_index, False).clip_slots[int(scene_index)]
    slot.delete_clip()
    return {"deleted": True}


def cmd_undo(link):
    song = link.song()
    if song.can_undo:
        song.undo()
        return {"undone": True}
    raise ValueError("Nothing left to undo in Ableton.")


COMMANDS = {
    "ping": cmd_ping,
    "get_snapshot": cmd_get_snapshot,
    "get_live_meters": cmd_get_live_meters,
    "reset_meters": cmd_reset_meters,
    "get_meters": cmd_get_meters,
    "create_audio_track": cmd_create_audio_track,
    "create_midi_track": cmd_create_midi_track,
    "create_return_track": cmd_create_return_track,
    "set_track_name": cmd_set_track_name,
    "delete_track": cmd_delete_track,
    "set_track_color": cmd_set_track_color,
    "set_volume": cmd_set_volume,
    "set_pan": cmd_set_pan,
    "set_mute": cmd_set_mute,
    "set_solo": cmd_set_solo,
    "set_send": cmd_set_send,
    "set_arm": cmd_set_arm,
    "set_monitoring": cmd_set_monitoring,
    "set_routing": cmd_set_routing,
    "list_presets": cmd_list_presets,
    "load_device": cmd_load_device,
    "list_devices": cmd_list_devices,
    "delete_device": cmd_delete_device,
    "set_effect_macro": cmd_set_effect_macro,
    "set_eq_band": cmd_set_eq_band,
    "reset_eq": cmd_reset_eq,
    "set_tempo": cmd_set_tempo,
    "play": cmd_play,
    "stop": cmd_stop,
    "create_scene": cmd_create_scene,
    "set_scene": cmd_set_scene,
    "delete_scene": cmd_delete_scene,
    "fire_scene": cmd_fire_scene,
    "next_scene": cmd_next_scene,
    "transpose_song": cmd_transpose_song,
    "import_audio": cmd_import_audio,
    "set_clip_gain": cmd_set_clip_gain,
    "set_clip_active": cmd_set_clip_active,
    "delete_clip": cmd_delete_clip,
    "undo": cmd_undo,
}


def create_instance(c_instance):
    return HolySoundLink(c_instance)
