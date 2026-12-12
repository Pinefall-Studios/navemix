"""Multi-provider LLM interface (Anthropic, OpenAI, Gemini, OpenRouter, Gloo AI Studio, and built-in Demo AI)."""

from __future__ import annotations

import json
import os
import re
import uuid
from dataclasses import dataclass, field
from typing import Any, Callable

import httpx


class ProviderError(Exception):
    """Volunteer-readable error when contacting an AI provider."""


class ProviderSetupError(ProviderError):
    """Raised when an AI provider key or configuration is missing or invalid."""


@dataclass
class TokenUsage:
    input_tokens: int = 0
    output_tokens: int = 0
    cache_read_tokens: int = 0


@dataclass
class LLMReply:
    stop_reason: str  # "end_turn" | "tool_use" | "max_tokens" | "refusal"
    content: list[dict[str, Any]]  # Anthropic-style blocks: text, thinking, tool_use
    usage: TokenUsage = field(default_factory=TokenUsage)


EventCallback = Callable[[str, Any], None]


class LLMProvider:
    name: str = "base"
    model: str = "unknown"

    def create(
        self,
        *,
        system: str,
        tools: list[dict[str, Any]],
        messages: list[dict[str, Any]],
        on_event: EventCallback | None = None,
    ) -> LLMReply:
        raise NotImplementedError

    def info(self) -> dict[str, Any]:
        return {"provider": self.name, "model": self.model, "ready": True, "is_demo": False}


def _to_openai_tools(tools: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [
        {
            "type": "function",
            "function": {
                "name": t["name"],
                "description": t.get("description", ""),
                "parameters": t.get("input_schema", {"type": "object", "properties": {}}),
            },
        }
        for t in tools
    ]


def _to_openai_messages(system: str, messages: list[dict[str, Any]]) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = [{"role": "system", "content": system}]
    for msg in messages:
        role = msg["role"]
        content = msg["content"]
        if isinstance(content, str):
            out.append({"role": role, "content": content})
            continue
        if role == "user":
            text_parts: list[str] = []
            for block in content:
                btype = block.get("type")
                if btype == "tool_result":
                    prefix = "Error: " if block.get("is_error") else ""
                    body = block.get("content", "")
                    if isinstance(body, list):
                        body = "\n".join(str(x.get("text", x)) for x in body)
                    out.append(
                        {
                            "role": "tool",
                            "tool_call_id": block["tool_use_id"],
                            "content": f"{prefix}{body}",
                        }
                    )
                elif btype == "text":
                    text_parts.append(block.get("text", ""))
            if text_parts:
                out.append({"role": "user", "content": "\n".join(text_parts)})
        elif role == "assistant":
            texts: list[str] = []
            tcalls: list[dict[str, Any]] = []
            for block in content:
                btype = block.get("type")
                if btype == "text" and block.get("text"):
                    texts.append(block["text"])
                elif btype == "tool_use":
                    tcalls.append(
                        {
                            "id": block["id"],
                            "type": "function",
                            "function": {
                                "name": block["name"],
                                "arguments": json.dumps(block.get("input", {})),
                            },
                        }
                    )
            entry: dict[str, Any] = {"role": "assistant", "content": "\n".join(texts) or None}
            if tcalls:
                entry["tool_calls"] = tcalls
            out.append(entry)
    return out


class AnthropicProvider(LLMProvider):
    """Direct Anthropic Messages API client over httpx with prompt caching & SSE streaming."""

    name = "anthropic"

    def __init__(self, api_key: str, model: str = "claude-sonnet-4-5", base_url: str = "https://api.anthropic.com") -> None:
        if not api_key:
            raise ProviderSetupError("ANTHROPIC_API_KEY is not set.")
        self.api_key = api_key
        self.model = model
        self.base_url = base_url.rstrip("/")

    def create(
        self,
        *,
        system: str,
        tools: list[dict[str, Any]],
        messages: list[dict[str, Any]],
        on_event: EventCallback | None = None,
    ) -> LLMReply:
        headers = {
            "x-api-key": self.api_key,
            "anthropic-version": "2023-06-01",
            "content-type": "application/json",
        }
        payload: dict[str, Any] = {
            "model": self.model,
            "max_tokens": 8192,
            "system": [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}],
            "messages": messages,
            "stream": True,
        }
        if tools:
            payload["tools"] = tools
            payload["tool_choice"] = {"type": "auto", "disable_parallel_tool_use": True}

        blocks: list[dict[str, Any]] = []
        current_block: dict[str, Any] | None = None
        json_buf = ""
        stop_reason = "end_turn"
        usage = TokenUsage()

        try:
            with httpx.Client(timeout=180.0) as client:
                with client.stream("POST", f"{self.base_url}/v1/messages", headers=headers, json=payload) as resp:
                    if resp.status_code in (401, 403):
                        raise ProviderSetupError("Your Anthropic API key was rejected. Check ANTHROPIC_API_KEY in .env.")
                    if resp.status_code == 429:
                        raise ProviderError("Anthropic is rate-limiting requests right now. Try again in a moment.")
                    if resp.status_code >= 400:
                        body = resp.read().decode("utf-8", errors="replace")[:400]
                        raise ProviderError(f"Anthropic returned HTTP {resp.status_code}: {body}")

                    for line in resp.iter_lines():
                        if not line.startswith("data:"):
                            continue
                        raw = line[5:].strip()
                        if not raw or raw == "[DONE]":
                            continue
                        ev = json.loads(raw)
                        etype = ev.get("type")
                        if etype == "message_start":
                            u = ev.get("message", {}).get("usage", {})
                            usage.input_tokens += int(u.get("input_tokens", 0))
                            usage.cache_read_tokens += int(u.get("cache_read_input_tokens", 0))
                        elif etype == "content_block_start":
                            cb = ev.get("content_block", {})
                            btype = cb.get("type")
                            json_buf = ""
                            if btype == "text":
                                current_block = {"type": "text", "text": cb.get("text", "")}
                            elif btype == "thinking":
                                current_block = {"type": "thinking", "thinking": cb.get("thinking", "")}
                            elif btype == "tool_use":
                                current_block = {
                                    "type": "tool_use",
                                    "id": cb.get("id", f"tool_{uuid.uuid4().hex[:8]}"),
                                    "name": cb.get("name", ""),
                                    "input": {},
                                }
                                if on_event:
                                    on_event("tool", current_block["name"])
                        elif etype == "content_block_delta" and current_block is not None:
                            delta = ev.get("delta", {})
                            dtype = delta.get("type")
                            if dtype == "text_delta":
                                chunk = delta.get("text", "")
                                current_block["text"] += chunk
                                if on_event and chunk:
                                    on_event("text", chunk)
                            elif dtype == "thinking_delta":
                                chunk = delta.get("thinking", "")
                                current_block["thinking"] += chunk
                                if on_event and chunk:
                                    on_event("thinking", chunk)
                            elif dtype == "input_json_delta":
                                json_buf += delta.get("partial_json", "")
                        elif etype == "content_block_stop" and current_block is not None:
                            if current_block["type"] == "tool_use":
                                try:
                                    current_block["input"] = json.loads(json_buf) if json_buf.strip() else {}
                                except json.JSONDecodeError:
                                    current_block["input"] = {"__raw__": json_buf}
                            blocks.append(current_block)
                            current_block = None
                            json_buf = ""
                        elif etype == "message_delta":
                            stop_reason = ev.get("delta", {}).get("stop_reason") or stop_reason
                            u = ev.get("usage", {})
                            usage.output_tokens += int(u.get("output_tokens", 0))
        except ProviderError:
            raise
        except httpx.HTTPError as exc:
            raise ProviderError(f"Couldn't reach Anthropic right now: {exc}") from exc

        return LLMReply(stop_reason=stop_reason, content=blocks, usage=usage)


class OpenAICompatProvider(LLMProvider):
    """OpenAI Chat Completions provider supporting OpenAI, Gemini OpenAI-compat, OpenRouter, and Gloo AI Studio."""

    def __init__(
        self,
        *,
        provider_name: str,
        api_key: str,
        model: str,
        base_url: str,
        extra_headers: dict[str, str] | None = None,
        extra_body: dict[str, Any] | None = None,
        send_parallel_flag: bool = True,
    ) -> None:
        if not api_key:
            raise ProviderSetupError(f"API key for {provider_name} is not set.")
        self.name = provider_name
        self.api_key = api_key
        self.model = model
        self.base_url = base_url.rstrip("/")
        self.extra_headers = extra_headers or {}
        self.extra_body = extra_body or {}
        self.send_parallel_flag = send_parallel_flag

    def create(
        self,
        *,
        system: str,
        tools: list[dict[str, Any]],
        messages: list[dict[str, Any]],
        on_event: EventCallback | None = None,
    ) -> LLMReply:
        headers = {
            "Authorization": f"Bearer {self.api_key}",
            "Content-Type": "application/json",
            **self.extra_headers,
        }
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": _to_openai_messages(system, messages),
            "stream": True,
            **self.extra_body,
        }
        if tools:
            payload["tools"] = _to_openai_tools(tools)
            if self.send_parallel_flag:
                payload["parallel_tool_calls"] = False

        text_acc = ""
        think_acc = ""
        tool_calls: dict[int, dict[str, str]] = {}
        finish_reason = "stop"
        usage = TokenUsage()
        url = self.base_url if self.base_url.endswith("/chat/completions") else f"{self.base_url}/chat/completions"

        try:
            with httpx.Client(timeout=180.0) as client:
                with client.stream("POST", url, headers=headers, json=payload) as resp:
                    if resp.status_code in (401, 403):
                        raise ProviderSetupError(f"Your {self.name} API key was rejected.")
                    if resp.status_code == 429:
                        raise ProviderError(f"{self.name} is busy right now. Try again shortly.")
                    if resp.status_code >= 400:
                        body = resp.read().decode("utf-8", errors="replace")[:400]
                        raise ProviderError(f"{self.name} returned HTTP {resp.status_code}: {body}")

                    ctype = resp.headers.get("content-type", "")
                    if "text/event-stream" not in ctype:
                        data = json.loads(resp.read().decode("utf-8"))
                        choice = (data.get("choices") or [{}])[0]
                        msg = choice.get("message") or {}
                        finish_reason = choice.get("finish_reason") or "stop"
                        text_acc = msg.get("content") or ""
                        if text_acc and on_event:
                            on_event("text", text_acc)
                        for i, tc in enumerate(msg.get("tool_calls") or []):
                            fn = tc.get("function") or {}
                            tool_calls[i] = {
                                "id": tc.get("id", f"call_{i}"),
                                "name": fn.get("name", ""),
                                "arguments": fn.get("arguments", "{}"),
                            }
                            if on_event and fn.get("name"):
                                on_event("tool", fn["name"])
                        u = data.get("usage") or {}
                        usage.input_tokens = int(u.get("prompt_tokens", 0))
                        usage.output_tokens = int(u.get("completion_tokens", 0))
                    else:
                        for line in resp.iter_lines():
                            if not line.startswith("data:"):
                                continue
                            raw = line[5:].strip()
                            if not raw or raw == "[DONE]":
                                continue
                            chunk = json.loads(raw)
                            u = chunk.get("usage")
                            if isinstance(u, dict):
                                usage.input_tokens = int(u.get("prompt_tokens", usage.input_tokens))
                                usage.output_tokens = int(u.get("completion_tokens", usage.output_tokens))
                            choices = chunk.get("choices") or []
                            if not choices:
                                continue
                            ch = choices[0]
                            if ch.get("finish_reason"):
                                finish_reason = ch["finish_reason"]
                            delta = ch.get("delta") or {}
                            if delta.get("reasoning_content"):
                                rc = delta["reasoning_content"]
                                think_acc += rc
                                if on_event:
                                    on_event("thinking", rc)
                            if delta.get("content"):
                                txt = delta["content"]
                                text_acc += txt
                                if on_event:
                                    on_event("text", txt)
                            for tc in delta.get("tool_calls") or []:
                                idx = int(tc.get("index", 0))
                                entry = tool_calls.setdefault(
                                    idx,
                                    {
                                        "id": tc.get("id") or f"call_{uuid.uuid4().hex[:8]}",
                                        "name": "",
                                        "arguments": "",
                                    },
                                )
                                if tc.get("id"):
                                    entry["id"] = tc["id"]
                                fn = tc.get("function") or {}
                                if fn.get("name"):
                                    entry["name"] += fn["name"]
                                    if on_event:
                                        on_event("tool", entry["name"])
                                if fn.get("arguments"):
                                    entry["arguments"] += fn["arguments"]
        except ProviderError:
            raise
        except httpx.HTTPError as exc:
            raise ProviderError(f"Couldn't reach {self.name}: {exc}") from exc

        blocks: list[dict[str, Any]] = []
        if think_acc:
            blocks.append({"type": "thinking", "thinking": think_acc})
        if text_acc:
            blocks.append({"type": "text", "text": text_acc})
        for idx in sorted(tool_calls):
            tc = tool_calls[idx]
            try:
                parsed = json.loads(tc["arguments"]) if tc["arguments"].strip() else {}
            except json.JSONDecodeError:
                parsed = {"__raw__": tc["arguments"]}
            blocks.append({"type": "tool_use", "id": tc["id"], "name": tc["name"], "input": parsed})

        if tool_calls:
            stop_reason = "tool_use"
        elif finish_reason == "length":
            stop_reason = "max_tokens"
        elif finish_reason == "content_filter":
            stop_reason = "refusal"
        else:
            stop_reason = "end_turn"

        return LLMReply(stop_reason=stop_reason, content=blocks, usage=usage)


class DemoRuleProvider(LLMProvider):
    """Built-in deterministic local AI sound tech — enables zero-key out-of-the-box demos & testing."""

    name = "demo"
    model = "local-sound-tech-v1"

    def info(self) -> dict[str, Any]:
        return {
            "provider": self.name,
            "model": self.model,
            "ready": True,
            "is_demo": True,
            "note": "Running built-in Demo Sound Tech AI (add an API key in .env to connect Claude, GPT, Gemini, or Gloo).",
        }

    def create(
        self,
        *,
        system: str,
        tools: list[dict[str, Any]],
        messages: list[dict[str, Any]],
        on_event: EventCallback | None = None,
    ) -> LLMReply:
        tool_names = {t["name"] for t in tools}
        last_user = self._extract_last_user_text(messages)

        # Expert Mode: Lead Engineer briefing
        if "brief_crew" in tool_names:
            return self._expert_lead(last_user, on_event)

        # Expert Mode: Specialist hand-back
        if "hand_back" in tool_names:
            return self._expert_specialist(system, last_user, on_event)

        # Check if previous turn was just a tool_result (e.g. after Apply or remember)
        if self._ended_with_tool_result(messages):
            reply = "Done — the updated session looks good. Tell me what else you'd like to tweak for Sunday."
            if on_event:
                on_event("text", reply)
            return LLMReply(stop_reason="end_turn", content=[{"type": "text", "text": reply}])

        return self._chat_response(last_user, on_event)

    @staticmethod
    def _extract_last_user_text(messages: list[dict[str, Any]]) -> str:
        for msg in reversed(messages):
            if msg["role"] == "user":
                c = msg["content"]
                if isinstance(c, str):
                    return c
                if isinstance(c, list):
                    texts = [b.get("text", "") for b in c if b.get("type") == "text"]
                    if texts:
                        return "\n".join(texts)
        return ""

    @staticmethod
    def _ended_with_tool_result(messages: list[dict[str, Any]]) -> bool:
        if not messages:
            return False
        last = messages[-1]
        if last["role"] == "user" and isinstance(last["content"], list):
            has_tr = any(b.get("type") == "tool_result" for b in last["content"])
            has_user_say = any("The volunteer says:" in b.get("text", "") for b in last["content"] if b.get("type") == "text")
            return has_tr and not has_user_say
        return False

    def _emit(self, text: str, thinking: str, tool_name: str | None, tool_input: dict[str, Any] | None, on_event: EventCallback | None) -> LLMReply:
        blocks: list[dict[str, Any]] = []
        if thinking:
            if on_event:
                on_event("thinking", thinking)
            blocks.append({"type": "thinking", "thinking": thinking})
        if text:
            if on_event:
                on_event("text", text)
            blocks.append({"type": "text", "text": text})
        if tool_name and tool_input is not None:
            if on_event:
                on_event("tool", tool_name)
            blocks.append(
                {
                    "type": "tool_use",
                    "id": f"demo_{uuid.uuid4().hex[:8]}",
                    "name": tool_name,
                    "input": tool_input,
                }
            )
            return LLMReply(stop_reason="tool_use", content=blocks, usage=TokenUsage(120, 80))
        return LLMReply(stop_reason="end_turn", content=blocks, usage=TokenUsage(90, 40))

    def _chat_response(self, full_prompt: str, on_event: EventCallback | None) -> LLMReply:
        # Split session notes vs volunteer message
        if "The volunteer says:" in full_prompt:
            session_part, user_msg = full_prompt.split("The volunteer says:", 1)
        else:
            session_part, user_msg = full_prompt, full_prompt
        msg = user_msg.strip()
        low = msg.casefold()

        # 0. Explicit "Remember ..." room fact always takes priority
        if low.startswith("remember "):
            fact = msg[len("remember ") :].strip()
            return self._emit(
                f'Got it — saving "{fact}" to your church Room Memory.',
                "Persisting church room fact.",
                "remember",
                {"facts": [fact], "forget": []},
                on_event,
            )

        # 1. Folder import report attached
        if '<song name="' in full_prompt and "Part tracks:" in full_prompt:
            actions: list[dict[str, Any]] = []
            for m in re.finditer(r'<song name="([^"]+)">(.*?)</song>', full_prompt, re.S):
                sname, body = m.group(1), m.group(2)
                bpm_m = re.search(r"Estimated BPM:\s*([0-9.]+)", body)
                add_song: dict[str, Any] = {"action": "add_song", "name": sname}
                if bpm_m:
                    add_song["bpm"] = float(bpm_m.group(1))
                actions.append(add_song)
                for pm in re.finditer(r"^\s+-\s+([^:]+):\s+(.+)$", body, re.M):
                    part_name = pm.group(1).strip()
                    fids = [f.strip() for f in pm.group(2).split(",") if f.strip()]
                    actions.append({"action": "import_part", "part": part_name, "files": fids, "song": sname})
            if actions:
                return self._emit(
                    "I scanned your stems and grouped them into clean church part tracks so every song shares the same console layout. Press Apply to import them.",
                    "Mapping scanned stems onto canonical part tracks with safe starting headroom.",
                    "propose_changes",
                    {"actions": actions},
                    on_event,
                )

        actions = []
        notes: list[str] = []

        # 2. Click / Guide routing safety
        if ("click" in low or "in-ear" in low or "iem" in low or "sunday" in low or "check" in low or "problem" in low or "fix" in low) and "click_on_main" in session_part.casefold() or (
            "click" in low and ("in-ear" in low or "iem" in low or "out of main" in low or "band" in low)
        ):
            actions.append(
                {
                    "action": "set_output",
                    "track": "Click",
                    "output": {"destination": "Ext. Out", "channel": "3/4 (Band IEM)"},
                }
            )
            notes.append("Route Click off Main speakers and into Band In-Ears (3/4)")

        # 3. Pastor mic silent / monitoring
        if ("pastor" in low or "mic" in low or "silent" in low or "check" in low or "fix" in low) and "live_mic_silent" in session_part.casefold():
            actions.append({"action": "set_monitoring", "track": "Pastor Mic", "mode": "in"})
            notes.append("Turn Live In monitoring on for Pastor Mic so the mic passes audio")

        # 4. Acoustic tinny / harsh / boxy EQ repair
        if ("acoustic" in low and any(w in low for w in ("tin", "harsh", "boxy", "eq", "fix", "mud", "warm"))) or (
            any(w in low for w in ("fix", "check", "problem")) and "Acoustic" in session_part and "EQ PROBLEMS" in session_part
        ):
            actions.append(
                {
                    "action": "set_eq",
                    "track": "Acoustic",
                    "flat_first": True,
                    "bands": [
                        {"band": 1, "on": True, "type": "low cut", "freq_hz": 95.0},
                        {"band": 3, "on": True, "type": "bell", "freq_hz": 280.0, "gain_db": -2.5, "q": 1.4},
                        {"band": 5, "on": True, "type": "bell", "freq_hz": 3200.0, "gain_db": -1.5, "q": 1.5},
                        {"band": 7, "on": True, "type": "high shelf", "freq_hz": 8500.0, "gain_db": 1.5, "q": 0.71},
                    ],
                }
            )
            notes.append("Replace the extreme Acoustic EQ spikes with a gentle, natural curve")

        # 5. Vocal buried / louder / clearer
        if ("vocal" in low or "singer" in low) and any(w in low for w in ("buried", "louder", "up", "bring", "more", "hear", "top")):
            actions.append({"action": "set_volume", "track": "Lead Vocal", "by_db": 3.5})
            actions.append(
                {
                    "action": "set_eq",
                    "track": "Lead Vocal",
                    "flat_first": False,
                    "bands": [
                        {"band": 1, "on": True, "type": "low cut", "freq_hz": 100.0},
                        {"band": 5, "on": True, "type": "bell", "freq_hz": 3000.0, "gain_db": 2.0, "q": 1.2},
                    ],
                }
            )
            notes.append("Lift Lead Vocal +3.5 dB and add a 100 Hz low cut + gentle presence lift")

        # 6. Transpose request
        tm = re.search(r"(?:transpose|move|put|key)\s+(?:[\"']?([a-z0-9 ]+?)[\"']?\s+)?(up|down)\s+(\d+|a\s+whole\s+step|a\s+half\s+step|one|two|three)", low)
        if tm:
            direction = 1 if tm.group(2) == "up" else -1
            raw_amt = tm.group(3)
            amt_map = {"a whole step": 2, "a half step": 1, "one": 1, "two": 2, "three": 3}
            semi = direction * (int(raw_amt) if raw_amt.isdigit() else amt_map.get(raw_amt, 2))
            song_target = self._guess_song_from_prompt(msg, session_part)
            actions.append({"action": "transpose_song", "song": song_target, "semitones": semi})
            notes.append(f'Transpose "{song_target}" by {semi:+d} semitones while keeping Click & Drums unchanged')

        # 7. Mute / leave out a track
        mm = re.search(r"\b(mute|unmute|leave out)\s+([a-z0-9 ]+?)(?:\s+in\s+([a-z0-9 ]+))?(?:[.!?]|$)", low)
        if mm and not actions:
            verb, track_q, song_q = mm.group(1), mm.group(2).strip(), (mm.group(3) or "").strip()
            act: dict[str, Any] = {"action": "set_mute", "track": track_q.title(), "on": verb != "unmute"}
            if song_q:
                act["song"] = song_q.title()
            actions.append(act)
            notes.append(f'{verb.title()} "{track_q.title()}"')

        # 8. Reverb / Delay tweak
        if ("reverb" in low or "delay" in low) and not actions:
            if "delay" in low:
                actions.append(
                    {
                        "action": "set_effect_macro",
                        "track": "B-Delay",
                        "device": "Delay",
                        "delay_sync": "dotted 1/8",
                        "feedback_pct": 35.0,
                    }
                )
                notes.append("Sync B-Delay to a worship dotted-eighth with 35% feedback")
            else:
                by_db = -3.0 if any(w in low for w in ("less", "down", "dry", "wash")) else 2.5
                actions.append({"action": "set_send", "track": "Lead Vocal", "to_return": "A-Reverb", "by_db": by_db})
                notes.append(f"Adjust Lead Vocal reverb send by {by_db:+.1f} dB")

        # 9. Add a track
        am = re.search(r"add\s+(?:a\s+|an\s+)?([a-z0-9 ]+?)(?:\s+on\s+input\s+(\d+(?:/\d+)?))?(?:[.!?]|$)", low)
        if am and not actions and "song" not in low:
            tname = am.group(1).replace("track", "").strip().title()
            inp = am.group(2)
            add_act: dict[str, Any] = {
                "action": "add_track",
                "name": tname,
                "devices": [{"device": "EQ Eight"}],
            }
            if inp:
                add_act["input"] = inp
                add_act["monitoring"] = "in"
            actions.append(add_act)
            notes.append(f'Add track "{tname}"')

        if actions:
            summary = "Here's what I recommend: " + "; ".join(notes) + ". Review the change slip and press Apply when ready."
            return self._emit(
                summary,
                "Checked session state and diagnostics to build a safe intent-only change slip.",
                "propose_changes",
                {"actions": actions},
                on_event,
            )

        # Helpful guidance answer when nothing matched directly
        text = (
            "I'm connected to your sound rig and ready to help. You can ask things like:\n"
            "- **\"Check the set for Sunday problems\"** (catches Click on Main, silent live mics, harsh EQ)\n"
            "- **\"The lead vocal is getting buried\"**\n"
            "- **\"The acoustic sounds like it's in a tin can\"**\n"
            "- **\"Transpose Goodness of God down 2 half steps\"**\n"
            "- Or press **Expert Mode** to have the 4-specialist mixing crew balance the whole rig automatically."
        )
        return self._emit(text, "Summarizing available sound desk assistance.", None, None, on_event)

    @staticmethod
    def _guess_song_from_prompt(msg: str, session_part: str) -> str:
        for m in re.finditer(r"^\s*\d+\.\s+([^\(\n]+)", session_part, re.M):
            candidate = m.group(1).strip()
            if candidate and candidate.casefold() in msg.casefold():
                return candidate
        m = re.search(r"^\s*1\.\s+([^\(\n]+)", session_part, re.M)
        return m.group(1).strip() if m else "Way Maker"

    def _expert_lead(self, prompt: str, on_event: EventCallback | None) -> LLMReply:
        briefs: dict[str, str] = {}
        if "live_mic_silent" in prompt or "Lead Vocal" in prompt and "no low cut" in prompt.casefold():
            briefs["vocals"] = "Ensure live vocal mics are monitored, add vocal low-cut & presence, and lift Lead Vocal to sit on top."
        if "Acoustic" in prompt and ("harsh" in prompt.casefold() or "hollow" in prompt.casefold() or "EQ PROBLEMS" in prompt):
            briefs["band"] = "Clean up harsh/extreme EQ on Acoustic and tighten instrument balance."
        if "click_on_main" in prompt or "smpte_unmuted" in prompt or "return_too_hot" in prompt:
            briefs["playback"] = "Move Click/Guide off Main speakers into Band IEMs and tame hot returns."
        if "fader_too_hot" in prompt and "Drums" in prompt:
            briefs["rhythm"] = "Restore headroom on Rhythm tracks (Drums/Bass)."

        if not briefs:
            return self._emit(
                "Everything looks clean, balanced, and Sunday-safe.",
                "Reviewed session diagnostics; no remaining critical or EQ issues.",
                "brief_crew",
                {"done": True, "summary": "All channels are balanced, EQ curves are clean, and click/guide routing is safe.", "briefs": {}},
                on_event,
            )
        return self._emit(
            f"Dispatching {len(briefs)} specialists to clean up the mix.",
            "Identified concrete routing, monitoring, level, and EQ issues across track groups.",
            "brief_crew",
            {"done": False, "summary": "Fixing Sunday safety issues, vocal clarity, and harsh EQ curves.", "briefs": briefs},
            on_event,
        )

    def _expert_specialist(self, system: str, prompt: str, on_event: EventCallback | None) -> LLMReply:
        actions: list[dict[str, Any]] = []
        note = "Checked my tracks — no changes needed."
        sys_low = system.casefold()

        if "vocals tech" in sys_low:
            if "Lead Vocal" in prompt:
                if "no low cut" in prompt.casefold() or "flat" in prompt.casefold():
                    actions.append(
                        {
                            "action": "set_eq",
                            "track": "Lead Vocal",
                            "flat_first": True,
                            "bands": [
                                {"band": 1, "on": True, "type": "low cut", "freq_hz": 100.0},
                                {"band": 3, "on": True, "type": "bell", "freq_hz": 260.0, "gain_db": -1.8, "q": 1.4},
                                {"band": 5, "on": True, "type": "bell", "freq_hz": 3100.0, "gain_db": 2.0, "q": 1.2},
                            ],
                        }
                    )
                if "-8.5 dB" in prompt or "-9." in prompt or "-10." in prompt:
                    actions.append({"action": "set_volume", "track": "Lead Vocal", "db": -3.5})
            if "live_mic_silent" in prompt and "Pastor Mic" in prompt:
                actions.append({"action": "set_monitoring", "track": "Pastor Mic", "mode": "in"})
            if actions:
                note = "Brought Lead Vocal forward with a clean 100 Hz low cut and enabled live monitoring on Pastor Mic."

        elif "band tech" in sys_low:
            if "Acoustic" in prompt and ("harsh" in prompt.casefold() or "hollow" in prompt.casefold()):
                actions.append(
                    {
                        "action": "set_eq",
                        "track": "Acoustic",
                        "flat_first": True,
                        "bands": [
                            {"band": 1, "on": True, "type": "low cut", "freq_hz": 95.0},
                            {"band": 3, "on": True, "type": "bell", "freq_hz": 300.0, "gain_db": -2.5, "q": 1.3},
                            {"band": 5, "on": True, "type": "bell", "freq_hz": 2800.0, "gain_db": -1.5, "q": 1.4},
                            {"band": 7, "on": True, "type": "high shelf", "freq_hz": 9000.0, "gain_db": 1.5, "q": 0.71},
                        ],
                    }
                )
                note = "Removed the extreme -14 dB scoop and +8 dB spike on Acoustic and put in a smooth, natural curve."

        elif "playback tech" in sys_low:
            if "click_on_main" in prompt and "Click" in prompt:
                actions.append(
                    {
                        "action": "set_output",
                        "track": "Click",
                        "output": {"destination": "Ext. Out", "channel": "3/4 (Band IEM)"},
                    }
                )
                note = "Moved Click off Main speakers and onto Band In-Ears (3/4)."

        elif "rhythm tech" in sys_low:
            if "Drums" in prompt and "fader_too_hot" in prompt:
                actions.append({"action": "set_volume", "track": "Drums", "db": -4.0})
                note = "Pulled Drums back into healthy headroom."

        return self._emit(
            note,
            "Applying safe, within-lane specialist fixes.",
            "hand_back",
            {"note": note, "actions": actions},
            on_event,
        )


def provider_from_env(env: dict[str, str] | None = None) -> LLMProvider:
    """Resolve the active AI provider from environment variables, falling back cleanly to Demo AI."""
    e = env if env is not None else dict(os.environ)
    choice = (e.get("HOLYSOUND_PROVIDER") or "auto").strip().casefold()
    model_override = (e.get("HOLYSOUND_MODEL") or "").strip()

    if choice == "auto":
        if e.get("ANTHROPIC_API_KEY"):
            choice = "anthropic"
        elif e.get("GLOO_API_KEY"):
            choice = "gloo"
        elif e.get("OPENAI_API_KEY"):
            choice = "openai"
        elif e.get("GEMINI_API_KEY"):
            choice = "gemini"
        elif e.get("OPENROUTER_API_KEY"):
            choice = "openrouter"
        else:
            choice = "demo"

    if choice == "demo":
        return DemoRuleProvider()

    if choice == "anthropic":
        return AnthropicProvider(
            api_key=e.get("ANTHROPIC_API_KEY", ""),
            model=model_override or "claude-sonnet-4-5",
            base_url=e.get("HOLYSOUND_BASE_URL", "https://api.anthropic.com"),
        )

    if choice == "openai":
        return OpenAICompatProvider(
            provider_name="openai",
            api_key=e.get("OPENAI_API_KEY", ""),
            model=model_override or "gpt-4.1",
            base_url=e.get("HOLYSOUND_BASE_URL", "https://api.openai.com/v1"),
        )

    if choice == "gemini":
        return OpenAICompatProvider(
            provider_name="gemini",
            api_key=e.get("GEMINI_API_KEY", ""),
            model=model_override or "gemini-2.5-flash",
            base_url=e.get("HOLYSOUND_BASE_URL", "https://generativelanguage.googleapis.com/v1beta/openai"),
        )

    if choice == "openrouter":
        return OpenAICompatProvider(
            provider_name="openrouter",
            api_key=e.get("OPENROUTER_API_KEY", ""),
            model=model_override or "anthropic/claude-sonnet-4.5",
            base_url=e.get("HOLYSOUND_BASE_URL", "https://openrouter.ai/api/v1"),
            extra_headers={"HTTP-Referer": "https://holysound.local", "X-Title": "HolySound"},
        )

    if choice in ("gloo", "gloo-ai"):
        extra_body: dict[str, Any] = {}
        tradition = (e.get("GLOO_TRADITION") or "").strip()
        if tradition:
            extra_body["tradition"] = tradition
        return OpenAICompatProvider(
            provider_name="gloo",
            api_key=e.get("GLOO_API_KEY", ""),
            model=model_override or "gloo-anthropic-claude-sonnet-4.5",
            base_url=e.get("HOLYSOUND_BASE_URL", "https://platform.ai.gloo.com/ai/v2/guarded"),
            extra_body=extra_body,
            send_parallel_flag=False,
        )

    raise ProviderSetupError(
        f"Unknown HOLYSOUND_PROVIDER '{choice}'. Choose one of: auto, anthropic, openai, gemini, openrouter, gloo, demo."
    )
