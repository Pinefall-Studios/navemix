"""HolySound CLI entrypoint: web console server, headless MCP server, evals, and demo stem generator."""

from __future__ import annotations

import argparse
import os
import secrets
import socket
import sys
from pathlib import Path

from dotenv import load_dotenv


def _lan_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))
            return s.getsockname()[0]
    except OSError:
        return "127.0.0.1"


def main(argv: list[str] | None = None) -> int:
    load_dotenv(override=False)

    parser = argparse.ArgumentParser(prog="holysound", description="HolySound church sound console & AI controller")
    sub = parser.add_subparsers(dest="command")

    # Default / serve command options
    serve_p = sub.add_parser("serve", help="Run the HolySound web console (default)")
    for p in (parser, serve_p):
        p.add_argument("--host", default="127.0.0.1", help="Bind host (default 127.0.0.1)")
        p.add_argument("--port", type=int, default=8765, help="Bind port (default 8765)")
        p.add_argument("--lan", action="store_true", help="Expose on church Wi-Fi (0.0.0.0) with a random PIN")
        p.add_argument("--pin", default=None, help="Custom PIN when using --lan")
        p.add_argument("--backend", choices=("simulated", "ableton", "x32"), default=None, help="Audio backend driver")
        p.add_argument("--provider", default=None, help="AI provider override (auto, anthropic, openai, gemini, openrouter, gloo, demo)")

    mcp_p = sub.add_parser("mcp", help="Run the stdio JSON-RPC 2.0 MCP server")
    mcp_p.add_argument("--url", default=None, help="Proxy to an already-running HolySound web server URL")
    mcp_p.add_argument("--backend", choices=("simulated", "ableton", "x32"), default=None)

    eval_p = sub.add_parser("eval", help="Run automated church-sound scenario evaluations")
    eval_p.add_argument("--live-ai", action="store_true", help="Evaluate against configured live LLM provider instead of Demo AI")

    stems_p = sub.add_parser("demo-stems", help="Generate synthetic WAV stem folders for testing stem import")
    stems_p.add_argument("--out", default=str(Path.home() / "Music" / "HolySound_Demo_Stems"))

    args = parser.parse_args(argv)

    if getattr(args, "backend", None):
        os.environ["HOLYSOUND_BACKEND"] = args.backend
    if getattr(args, "provider", None):
        os.environ["HOLYSOUND_PROVIDER"] = args.provider

    cmd = args.command or "serve"

    if cmd == "mcp":
        from holysound.mcp_server import serve_mcp

        serve_mcp(url=args.url)
        return 0

    if cmd == "eval":
        from holysound.evals import run_eval_suite

        results = run_eval_suite(use_live_provider=args.live_ai)
        passed = sum(1 for r in results if r.passed)
        for r in results:
            mark = "PASS" if r.passed else "FAIL"
            print(f"[{mark}] {r.name} — {r.detail}")
        print(f"\nScore: {passed}/{len(results)} scenarios passed.")
        return 0 if passed == len(results) else 1

    if cmd == "demo-stems":
        from holysound.demo_stems import generate_demo_song_folder

        out = Path(args.out).expanduser().resolve()
        created = generate_demo_song_folder(out)
        print(f"Generated {len(created)} synthetic WAV stems in {out}")
        return 0

    # Serve web console
    import uvicorn
    from holysound.server import create_fastapi_app

    host = "0.0.0.0" if args.lan else args.host
    lan_pin = args.pin or (f"{secrets.randbelow(9000) + 1000}" if args.lan else None)
    app = create_fastapi_app(lan_pin=lan_pin)

    print(f"HolySound console -> http://127.0.0.1:{args.port}")
    if args.lan:
        print(f"Church Wi-Fi link -> http://{_lan_ip()}:{args.port}   (PIN: {lan_pin})")
    uvicorn.run(app, host=host, port=args.port, log_level="info")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
