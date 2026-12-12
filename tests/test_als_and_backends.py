"""Tests for offline .als XML rendering invariants, X32 OSC encoding, and HolySoundLink helpers."""

from __future__ import annotations

import gzip
import xml.etree.ElementTree as ET

from holysound.ableton_remote.HolySoundLink import _parse_db, _parse_number, _set_by_display
from holysound.actions import AddTrack, SetTempo
from holysound.backends.als_writer import RigSpec, TrackSpec, actions_to_rigspec, render_als
from holysound.backends.osc_mixer import db_to_x32_fader, encode_osc_message


def test_als_writer_invariants_and_routing():
    spec = RigSpec(
        tempo=76.0,
        tracks=[
            TrackSpec(name="Lead Vocal", kind="audio", input_channel=1, volume_db=-3.0, pan=0.0),
            TrackSpec(name="Acoustic", kind="audio", input_channel=3, volume_db=-6.0, pan=-0.2),
            TrackSpec(name="Keys Pad", kind="midi", volume_db=-8.0, pan=0.0),
            TrackSpec(name="Click", kind="audio", input_channel=None, output_channel="3/4 (Band IEM)"),
        ],
    )
    als_bytes, notes = render_als(spec)
    assert als_bytes[:2] == b"\x1f\x8b"
    assert any("Click" in n for n in notes)

    xml_text = gzip.decompress(als_bytes).decode("utf-8")
    assert xml_text.startswith('<?xml version="1.0" encoding="UTF-8"?>\n')
    root = ET.fromstring(xml_text)

    # Check all 4 tracks exist before ReturnTrack
    tracks_children = list(root.find("./LiveSet/Tracks"))
    tags = [el.tag for el in tracks_children]
    assert tags == ["AudioTrack", "AudioTrack", "MidiTrack", "AudioTrack", "ReturnTrack"]

    # Check input routing target on Lead Vocal (mono input 1 -> M0) vs Click (No Input)
    lead_target = tracks_children[0].find("./DeviceChain/AudioInputRouting/Target").attrib["Value"]
    click_target = tracks_children[3].find("./DeviceChain/AudioInputRouting/Target").attrib["Value"]
    assert lead_target == "AudioIn/External/M0"
    assert click_target == "AudioIn/None"

    # Verify pointee-pool uniqueness & NextPointeeId > max(ID)
    pool_ids = []
    for el in root.iter():
        if "Id" in el.attrib and (el.tag == "Pointee" or el.tag.endswith("Target")):
            pool_ids.append(int(el.attrib["Id"]))
    assert len(pool_ids) == len(set(pool_ids))
    next_pid = int(root.find("./LiveSet/NextPointeeId").attrib["Value"])
    assert next_pid > max(pool_ids)


def test_actions_to_rigspec_filters_non_exportable():
    spec, notes = actions_to_rigspec(
        [
            AddTrack(name="Vocal 1", input="1", volume_db=-4.0),
            SetTempo(bpm=80.0),
        ]
    )
    assert spec is not None and len(spec.tracks) == 1
    assert any("Ableton Live open" in n for n in notes)


def test_osc_encoding_and_x32_fader_law():
    pkt = encode_osc_message("/ch/01/mix/fader", 0.75)
    assert pkt.startswith(b"/ch/01/mix/fader\x00\x00\x00\x00,f\x00\x00")
    assert len(pkt) % 4 == 0
    assert db_to_x32_fader(-70.0) == 0.0
    assert abs(db_to_x32_fader(0.0) - 0.75) < 0.01
    assert db_to_x32_fader(10.0) == 1.0


def test_holysoundlink_display_binary_search():
    class FakeParam:
        min = 0.0
        max = 1.0
        value = 0.5

        def str_for_value(self, v: float) -> str:
            # Nonlinear frequency scale 20 Hz .. 20 kHz
            hz = 20.0 * (1000.0 ** v)
            return f"{hz / 1000.0:.2f} kHz" if hz >= 1000.0 else f"{hz:.1f} Hz"

    p = FakeParam()
    disp = _set_by_display(p, 1200.0)
    assert abs(_parse_number(disp) - 1200.0) < 25.0
    assert _parse_db("\u22126.5 dB") == -6.5
    assert _parse_db("-inf dB") == float("-inf")
