"""The gateway against the real, pinned ``claude-agent-sdk``.

No Claude process is started and no account is called: process creation is
intercepted, or a stand-in transport replays CLI frames.
"""

from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

GATEWAY_DIR = Path(__file__).resolve().parents[1]
if str(GATEWAY_DIR) not in sys.path:
    sys.path.insert(0, str(GATEWAY_DIR))

import server  # noqa: E402

try:
    import anyio
    import claude_agent_sdk
    from claude_agent_sdk._internal.transport import subprocess_cli
except ImportError:  # pragma: no cover - SDK not installed
    claude_agent_sdk = None

HOSTILE_ENV = {
    "ANTHROPIC_API_KEY": "sk-ant-api03-" + "H" * 40,
    "ANTHROPIC_AUTH_TOKEN": "host-auth-token",
    "ANTHROPIC_BASE_URL": "https://elsewhere.example.invalid",
    "CLAUDE_CODE_USE_BEDROCK": "1",
    "CLAUDE_CODE_USE_VERTEX": "1",
    "CLAUDE_CODE_USE_FOUNDRY": "1",
    "CLAUDE_CODE_OAUTH_TOKEN": "sk-ant-oat01-" + "H" * 40,
    "CLAUDE_CONFIG_DIR": "/host/config",
    "CLAUDE_CODE_SESSION_ID": "sess_host",
    "CLAUDE_CODE_HOST_FOO": "drop",
    "CLAUDE_BG_TASK": "1",
    "CLAUDE_EFFORT": "max",
    "AI_AGENT": "claude-code-2",
}


class _Spawned(Exception):
    pass


@unittest.skipIf(claude_agent_sdk is None, "claude-agent-sdk is not installed")
class TestRealSdk(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        env_guard = patch.dict(os.environ, HOSTILE_ENV)
        env_guard.start()
        self.addCleanup(env_guard.stop)
        host_token = patch.object(server, "_host_oauth_token", None)
        host_token.start()
        self.addCleanup(host_token.stop)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.profile_dir = Path(tmp.name)
        os.environ["CLAUDE_AGENT_SDK_SKIP_VERSION_CHECK"] = "1"

    async def _child_env(self, profile_dir: Path | None) -> dict[str, str]:
        """The environment the SDK really hands to the CLI process."""
        seen: dict[str, str] = {}

        async def fake_open_process(*_args, env, **_kwargs):
            seen.update(env)
            raise _Spawned("stop before starting the CLI")

        with patch.object(
            server, "_find_claude_cli", return_value=sys.executable
        ), patch.object(subprocess_cli.anyio, "open_process", fake_open_process):
            with self.assertRaises(Exception):
                await server._run_turn(
                    {"messages": [{"role": "user", "content": "hi"}]},
                    profile_dir=profile_dir,
                )
        self.assertTrue(seen, "the SDK did not try to start the CLI")
        return seen

    async def test_default_account_child_env_is_isolated(self) -> None:
        env = await self._child_env(None)
        for name in HOSTILE_ENV:
            if name != "CLAUDE_CODE_OAUTH_TOKEN":
                self.assertNotIn(name, env)
        self.assertEqual(
            env["CLAUDE_CODE_OAUTH_TOKEN"], HOSTILE_ENV["CLAUDE_CODE_OAUTH_TOKEN"]
        )

    async def test_named_account_never_inherits_the_host_token(self) -> None:
        await self._child_env(None)
        env = await self._child_env(self.profile_dir)
        self.assertNotIn("CLAUDE_CODE_OAUTH_TOKEN", env)
        self.assertNotIn("ANTHROPIC_API_KEY", env)
        self.assertEqual(env["CLAUDE_CONFIG_DIR"], str(self.profile_dir))

    async def test_stored_console_key_reaches_the_child(self) -> None:
        key = "sk-ant-api03-" + "S" * 40
        server._store_profile_token(self.profile_dir, key)
        env = await self._child_env(self.profile_dir)
        self.assertEqual(env["ANTHROPIC_API_KEY"], key)
        self.assertNotIn("ANTHROPIC_BASE_URL", env)
        self.assertNotIn("CLAUDE_CODE_OAUTH_TOKEN", env)

    async def _turn_from_frames(
        self, frames: list[dict], *, exit_code: int | None = None
    ) -> dict:
        """Run a turn where the CLI prints ``frames`` and then exits."""

        class Replay(claude_agent_sdk.Transport):
            def __init__(self) -> None:
                self.send, self.receive = anyio.create_memory_object_stream(100)

            async def connect(self) -> None:
                pass

            async def write(self, data: str) -> None:
                import json

                request = json.loads(data)
                if request.get("type") == "control_request":
                    await self.send.send(
                        {
                            "type": "control_response",
                            "response": {
                                "subtype": "success",
                                "request_id": request["request_id"],
                                "response": {},
                            },
                        }
                    )
                elif request.get("type") == "user":
                    for frame in frames:
                        await self.send.send(frame)
                    await self.send.send(None)

            async def read_messages(self):
                async for frame in self.receive:
                    if frame is None:
                        break
                    yield frame
                if exit_code is not None:
                    raise claude_agent_sdk.ProcessError("failed", exit_code=exit_code)

            async def close(self) -> None:
                pass

            def is_ready(self) -> bool:
                return True

            async def end_input(self) -> None:
                pass

        real_query = claude_agent_sdk.query

        def query(*, prompt, options):
            return real_query(prompt=prompt, options=options, transport=Replay())

        with patch.object(claude_agent_sdk, "query", query):
            return await server._run_turn(
                {"messages": [{"role": "user", "content": "hi"}]}
            )

    async def test_real_error_frames_are_not_a_reply(self) -> None:
        for error, status, code in (
            ("authentication_failed", 401, "auth_failed"),
            ("oauth_org_not_allowed", 401, "auth_failed"),
            ("rate_limit", 429, "rate_limited"),
            ("billing_error", 402, "billing_failed"),
            ("model_not_found", 404, "model_not_found"),
            ("server_error", 502, "turn_failed"),
        ):
            frames = [
                {
                    "type": "assistant",
                    "message": {
                        "model": "<synthetic>",
                        "content": [{"type": "text", "text": "API Error: nope"}],
                    },
                    "error": error,
                },
                _result_frame("success", is_error=True, result="API Error: nope"),
            ]
            with self.subTest(error=error):
                with self.assertRaises(server.TurnError) as caught:
                    await self._turn_from_frames(frames, exit_code=1)
                self.assertEqual(
                    (caught.exception.status, caught.exception.code), (status, code)
                )

    async def test_real_result_error_uses_the_api_status(self) -> None:
        frame = _result_frame(
            "success", is_error=True, result="API Error: x", api_error_status=429
        )
        with self.assertRaises(server.TurnError) as caught:
            await self._turn_from_frames([frame], exit_code=1)
        self.assertEqual(caught.exception.code, "rate_limited")

    def test_result_error_exception_is_classified(self) -> None:
        exc = claude_agent_sdk.ResultError(
            "Claude Code returned an error result: x",
            data={"subtype": "success", "api_error_status": 402},
        )
        self.assertEqual(server._classify_turn_error(exc)[:2], (402, "billing_failed"))


def _result_frame(subtype: str, **extra) -> dict:
    return {
        "type": "result",
        "subtype": subtype,
        "duration_ms": 1,
        "duration_api_ms": 1,
        "is_error": False,
        "num_turns": 1,
        "session_id": "s",
        **extra,
    }


if __name__ == "__main__":
    unittest.main()
