"""Offline Ableton Live 12 (.als) gzipped XML session renderer with pointee-pool invariant checks."""

from __future__ import annotations

import copy
import gzip
import re
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any

from pydantic import BaseModel, Field

from holysound.actions import Action, AddTrack

LIVE_CORE_LIB_CANDIDATES: tuple[Path, ...] = (
    Path("/Applications/Ableton Live 12 Suite.app/Contents/App-Resources/Core Library"),
    Path("/Applications/Ableton Live 12 Standard.app/Contents/App-Resources/Core Library"),
    Path("/Applications/Ableton Live 12 Intro.app/Contents/App-Resources/Core Library"),
    Path("/Applications/Ableton Live 12 Trial.app/Contents/App-Resources/Core Library"),
)

# Minimal, structurally valid Ableton Live 12 XML skeleton with verified pointee-pool layout
_BASE_TEMPLATE_XML = """<?xml version="1.0" encoding="UTF-8"?>
<Ableton MajorVersion="5" MinorVersion="12.0_12049" SchemaChangeCount="3" Creator="Ableton Live 12.1" Revision="">
\t<LiveSet>
\t\t<NextPointeeId Value="100" />
\t\t<OverwriteProtectionNumber Value="3073" />
\t\t<LomId Value="0" />
\t\t<Tracks>
\t\t\t<AudioTrack Id="8">
\t\t\t\t<LomId Value="0" />
\t\t\t\t<Name>
\t\t\t\t\t<EffectiveName Value="Audio" />
\t\t\t\t\t<UserName Value="Audio" />
\t\t\t\t</Name>
\t\t\t\t<Color Value="0" />
\t\t\t\t<DeviceChain>
\t\t\t\t\t<AudioInputRouting>
\t\t\t\t\t\t<Target Value="AudioIn/None" />
\t\t\t\t\t\t<UpperDisplayString Value="No Input" />
\t\t\t\t\t\t<LowerDisplayString Value="" />
\t\t\t\t\t</AudioInputRouting>
\t\t\t\t\t<AudioOutputRouting>
\t\t\t\t\t\t<Target Value="AudioOut/Main" />
\t\t\t\t\t\t<UpperDisplayString Value="Master" />
\t\t\t\t\t\t<LowerDisplayString Value="" />
\t\t\t\t\t</AudioOutputRouting>
\t\t\t\t\t<Mixer>
\t\t\t\t\t\t<LomId Value="0" />
\t\t\t\t\t\t<Volume>
\t\t\t\t\t\t\t<LomId Value="0" />
\t\t\t\t\t\t\t<Manual Value="1" />
\t\t\t\t\t\t\t<AutomationTarget Id="10">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t\t<ModulationTarget Id="11">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</ModulationTarget>
\t\t\t\t\t\t</Volume>
\t\t\t\t\t\t<Pan>
\t\t\t\t\t\t\t<LomId Value="0" />
\t\t\t\t\t\t\t<Manual Value="0" />
\t\t\t\t\t\t\t<AutomationTarget Id="12">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t\t<ModulationTarget Id="13">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</ModulationTarget>
\t\t\t\t\t\t</Pan>
\t\t\t\t\t\t<Sends>
\t\t\t\t\t\t\t<TrackSendHolder Id="0">
\t\t\t\t\t\t\t\t<Send>
\t\t\t\t\t\t\t\t\t<Manual Value="0.0003162277571" />
\t\t\t\t\t\t\t\t\t<AutomationTarget Id="14">
\t\t\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t\t\t</Send>
\t\t\t\t\t\t\t</TrackSendHolder>
\t\t\t\t\t\t</Sends>
\t\t\t\t\t</Mixer>
\t\t\t\t\t<DeviceChain>
\t\t\t\t\t\t<Devices />
\t\t\t\t\t</DeviceChain>
\t\t\t\t</DeviceChain>
\t\t\t</AudioTrack>
\t\t\t<MidiTrack Id="9">
\t\t\t\t<LomId Value="0" />
\t\t\t\t<Name>
\t\t\t\t\t<EffectiveName Value="MIDI" />
\t\t\t\t\t<UserName Value="MIDI" />
\t\t\t\t</Name>
\t\t\t\t<Color Value="1" />
\t\t\t\t<DeviceChain>
\t\t\t\t\t<AudioOutputRouting>
\t\t\t\t\t\t<Target Value="AudioOut/Main" />
\t\t\t\t\t\t<UpperDisplayString Value="Master" />
\t\t\t\t\t\t<LowerDisplayString Value="" />
\t\t\t\t\t</AudioOutputRouting>
\t\t\t\t\t<Mixer>
\t\t\t\t\t\t<LomId Value="0" />
\t\t\t\t\t\t<Volume>
\t\t\t\t\t\t\t<Manual Value="1" />
\t\t\t\t\t\t\t<AutomationTarget Id="20">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t</Volume>
\t\t\t\t\t\t<Pan>
\t\t\t\t\t\t\t<Manual Value="0" />
\t\t\t\t\t\t\t<AutomationTarget Id="21">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t</Pan>
\t\t\t\t\t\t<Sends>
\t\t\t\t\t\t\t<TrackSendHolder Id="0">
\t\t\t\t\t\t\t\t<Send>
\t\t\t\t\t\t\t\t\t<Manual Value="0.0003162277571" />
\t\t\t\t\t\t\t\t\t<AutomationTarget Id="22">
\t\t\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t\t\t</Send>
\t\t\t\t\t\t\t</TrackSendHolder>
\t\t\t\t\t\t</Sends>
\t\t\t\t\t</Mixer>
\t\t\t\t\t<DeviceChain>
\t\t\t\t\t\t<Devices />
\t\t\t\t\t</DeviceChain>
\t\t\t\t</DeviceChain>
\t\t\t</MidiTrack>
\t\t\t<ReturnTrack Id="10">
\t\t\t\t<LomId Value="0" />
\t\t\t\t<Name>
\t\t\t\t\t<EffectiveName Value="A-Reverb" />
\t\t\t\t\t<UserName Value="A-Reverb" />
\t\t\t\t</Name>
\t\t\t\t<DeviceChain>
\t\t\t\t\t<Mixer>
\t\t\t\t\t\t<Volume>
\t\t\t\t\t\t\t<Manual Value="0.7079457844" />
\t\t\t\t\t\t\t<AutomationTarget Id="30">
\t\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t\t</Volume>
\t\t\t\t\t</Mixer>
\t\t\t\t\t<DeviceChain>
\t\t\t\t\t\t<Devices />
\t\t\t\t\t</DeviceChain>
\t\t\t\t</DeviceChain>
\t\t\t</ReturnTrack>
\t\t</Tracks>
\t\t<MasterTrack>
\t\t\t<LomId Value="0" />
\t\t\t<DeviceChain>
\t\t\t\t<Mixer>
\t\t\t\t\t<Tempo>
\t\t\t\t\t\t<Manual Value="72" />
\t\t\t\t\t\t<AutomationTarget Id="40">
\t\t\t\t\t\t\t<LockEnvelope Value="0" />
\t\t\t\t\t\t</AutomationTarget>
\t\t\t\t\t</Tempo>
\t\t\t\t</Mixer>
\t\t\t</DeviceChain>
\t\t</MasterTrack>
\t\t<Scenes />
\t</LiveSet>
</Ableton>
"""

_TRACK_REF_RE = re.compile(r"Track\.(\d+)")


class TrackSpec(BaseModel):
    name: str = Field(..., min_length=1, max_length=64)
    kind: str = "audio"
    input_channel: int | None = Field(None, ge=1, le=64)
    output_channel: str | None = None
    volume_db: float = Field(0.0, ge=-70.0, le=6.0)
    pan: float = Field(0.0, ge=-1.0, le=1.0)
    devices: list[str] = Field(default_factory=list)


class RigSpec(BaseModel):
    tempo: float = Field(72.0, ge=20.0, le=300.0)
    tracks: list[TrackSpec] = Field(..., min_length=1)


def gain_from_db(db: float) -> float:
    return 10.0 ** (db / 20.0)


def _in_pointee_pool(el: ET.Element) -> bool:
    return "Id" in el.attrib and (el.tag == "Pointee" or el.tag.endswith("Target"))


def _find_core_library() -> Path | None:
    for p in LIVE_CORE_LIB_CANDIDATES:
        if p.is_dir():
            return p
    return None


def _load_stock_adv(device_name: str, core_lib: Path | None) -> ET.Element | None:
    if core_lib is None:
        return None
    default_adv = core_lib / "Defaults" / "Audio Effects" / f"{device_name}.adv"
    candidate: Path | None = default_adv if default_adv.is_file() else None
    if candidate is None:
        dev_dir = core_lib / "Devices" / "Audio Effects" / device_name
        if dev_dir.is_dir():
            advs = sorted(dev_dir.glob("*.adv"))
            if advs:
                candidate = advs[0]
    if candidate is None:
        return None
    raw = candidate.read_bytes()
    xml_bytes = gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw
    root = ET.fromstring(xml_bytes)
    children = [c for c in root if c.tag != "OverwriteProtectionNumber"]
    if len(children) != 1:
        return None
    return children[0]


def render_als(spec: RigSpec, template_path: Path | None = None) -> tuple[bytes, list[str]]:
    """Render a RigSpec into gzip-compressed Ableton Live 12 .als bytes + export notes."""
    notes: list[str] = []
    if template_path is not None and template_path.exists():
        raw = template_path.read_bytes()
        xml_bytes = gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw
        root = ET.fromstring(xml_bytes)
    else:
        root = ET.fromstring(_BASE_TEMPLATE_XML.encode("utf-8"))

    live_set = root.find("LiveSet")
    if live_set is None:
        raise ValueError("Template XML missing <LiveSet>.")
    tracks_el = live_set.find("Tracks")
    if tracks_el is None:
        raise ValueError("Template XML missing <Tracks>.")

    next_pointee_el = live_set.find("NextPointeeId")
    next_pointee = int(next_pointee_el.attrib.get("Value", "100")) if next_pointee_el is not None else 100

    # Harvest donor tracks and preserve ReturnTracks
    audio_donor: ET.Element | None = None
    midi_donor: ET.Element | None = None
    returns: list[ET.Element] = []
    max_track_id = 0

    for child in list(tracks_el):
        tid = int(child.attrib.get("Id", "0"))
        max_track_id = max(max_track_id, tid)
        if child.tag == "AudioTrack":
            audio_donor = copy.deepcopy(child)
            tracks_el.remove(child)
        elif child.tag == "MidiTrack":
            midi_donor = copy.deepcopy(child)
            tracks_el.remove(child)
        elif child.tag == "ReturnTrack":
            returns.append(child)
        else:
            tracks_el.remove(child)

    if audio_donor is None:
        raise ValueError("Template missing donor AudioTrack.")
    if midi_donor is None:
        midi_donor = copy.deepcopy(audio_donor)

    return_ids = {int(r.attrib.get("Id", "-1")) for r in returns}
    next_track_id = max_track_id + 1
    core_lib = _find_core_library()

    def renumber_subtree(subtree: ET.Element) -> None:
        nonlocal next_pointee
        id_map: dict[str, str] = {}
        for el in subtree.iter():
            if _in_pointee_pool(el):
                old_id = el.attrib["Id"]
                new_id = str(next_pointee)
                next_pointee += 1
                el.attrib["Id"] = new_id
                id_map[old_id] = new_id
        for el in subtree.iter("PointeeId"):
            val = el.attrib.get("Value")
            if val in id_map:
                el.attrib["Value"] = id_map[val]

    # Set Master tempo
    tempo_manual = live_set.find(".//MasterTrack//Tempo/Manual")
    if tempo_manual is not None:
        tempo_manual.attrib["Value"] = repr(round(spec.tempo, 2))

    # Build each track before ReturnTracks
    insert_idx = 0
    for ts in spec.tracks:
        donor = copy.deepcopy(midi_donor if ts.kind == "midi" else audio_donor)
        donor_id = int(donor.attrib.get("Id", "-1"))
        new_id = next_track_id
        next_track_id += 1
        donor.attrib["Id"] = str(new_id)
        renumber_subtree(donor)

        # Name (write both EffectiveName and UserName)
        eff = donor.find("./Name/EffectiveName")
        usr = donor.find("./Name/UserName")
        if eff is not None:
            eff.attrib["Value"] = ts.name
        if usr is not None:
            usr.attrib["Value"] = ts.name

        # Volume & Pan
        vol = donor.find("./DeviceChain/Mixer/Volume/Manual")
        if vol is not None:
            vol.attrib["Value"] = repr(gain_from_db(ts.volume_db))
        pan = donor.find("./DeviceChain/Mixer/Pan/Manual")
        if pan is not None:
            pan.attrib["Value"] = repr(float(ts.pan))

        # Audio input routing
        in_route = donor.find("./DeviceChain/AudioInputRouting")
        if in_route is not None and ts.kind == "audio":
            tgt = in_route.find("Target")
            up = in_route.find("UpperDisplayString")
            lo = in_route.find("LowerDisplayString")
            if ts.input_channel is None:
                if tgt is not None:
                    tgt.attrib["Value"] = "AudioIn/None"
                if up is not None:
                    up.attrib["Value"] = "No Input"
                if lo is not None:
                    lo.attrib["Value"] = ""
            else:
                if tgt is not None:
                    tgt.attrib["Value"] = f"AudioIn/External/M{ts.input_channel - 1}"
                if up is not None:
                    up.attrib["Value"] = "Ext. In"
                if lo is not None:
                    lo.attrib["Value"] = str(ts.input_channel)

        if ts.output_channel and ts.output_channel != "Master":
            notes.append(f'"{ts.name}" external output "{ts.output_channel}" must be confirmed once opened in Ableton.')

        # Remap any embedded Track.<id> routing targets safely
        dc = donor.find("DeviceChain")
        if dc is not None:
            for tgt_el in dc.iter("Target"):
                val = tgt_el.attrib.get("Value", "")

                def _remap(m: re.Match[str]) -> str:
                    ref_id = int(m.group(1))
                    if ref_id == donor_id:
                        return f"Track.{new_id}"
                    if ref_id in return_ids:
                        return m.group(0)
                    raise ValueError(f"Stale track reference Track.{ref_id} in donor template.")

                tgt_el.attrib["Value"] = _TRACK_REF_RE.sub(_remap, val)

        # Devices
        devices_el = donor.find("./DeviceChain/DeviceChain/Devices")
        if devices_el is not None:
            for old_dev in list(devices_el):
                devices_el.remove(old_dev)
            for dev_name in ts.devices:
                dev_el = _load_stock_adv(dev_name, core_lib)
                if dev_el is not None:
                    renumber_subtree(dev_el)
                    dev_el.attrib["Id"] = str(len(devices_el) + 1)
                    devices_el.append(dev_el)
                else:
                    notes.append(f'Effect "{dev_name}" on "{ts.name}" skipped (Ableton Core Library not installed on this Mac).')

        tracks_el.insert(insert_idx, donor)
        insert_idx += 1

    # Verify pointee-pool uniqueness & NextPointeeId invariant before writing
    seen_ids: set[int] = set()
    for el in root.iter():
        if _in_pointee_pool(el):
            pid = int(el.attrib["Id"])
            if pid in seen_ids:
                raise ValueError(f"Duplicate pointee pool ID detected: {pid}")
            seen_ids.add(pid)
    max_pid = max(seen_ids, default=0)
    if next_pointee <= max_pid:
        next_pointee = max_pid + 1
    if next_pointee_el is not None:
        next_pointee_el.attrib["Value"] = str(next_pointee)

    # Check dangling PointeeId refs
    for el in root.iter("PointeeId"):
        val = int(el.attrib.get("Value", "-1"))
        if val not in seen_ids:
            raise ValueError(f"Dangling PointeeId reference: {val}")

    body = ET.tostring(root, encoding="utf-8")
    body = body.replace(b"/>", b" />")
    xml_out = b'<?xml version="1.0" encoding="UTF-8"?>\n' + body + b"\n"
    return gzip.compress(xml_out), notes


def actions_to_rigspec(actions: list[Action], tempo: float = 72.0) -> tuple[RigSpec | None, list[str]]:
    """Extract exportable AddTrack actions into a RigSpec, noting everything that requires Live open."""
    tracks: list[TrackSpec] = []
    notes: list[str] = []

    for act in actions:
        if isinstance(act, AddTrack):
            inp_num: int | None = None
            if act.input:
                if "/" in act.input:
                    notes.append(f'Stereo input "{act.input}" on "{act.name}" requires Ableton open; exported as mono.')
                    inp_num = int(act.input.split("/")[0])
                elif act.input.isdigit():
                    inp_num = int(act.input)
            out_ch = act.output.channel if (act.output and act.output.destination != "Master") else None
            tracks.append(
                TrackSpec(
                    name=act.name,
                    kind=act.kind,
                    input_channel=inp_num,
                    output_channel=out_ch,
                    volume_db=act.volume_db if act.volume_db is not None else 0.0,
                    pan=act.pan if act.pan is not None else 0.0,
                    devices=[d.device for d in act.devices],
                )
            )
        else:
            notes.append(f'"{act.describe()}" only works with Ableton Live open.')

    if not tracks:
        return None, notes
    return RigSpec(tempo=tempo, tracks=tracks), notes
