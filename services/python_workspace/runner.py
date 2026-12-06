"""Sandboxed Python script runner for SeraBot's managed Python workspace.

Executes a caller-supplied script inside a single ephemeral working directory
containing `in/`, `out/`, and `tmp/`. Reads optional structured `ARGS` JSON,
blocks subprocess creation unconditionally, optionally blocks outbound socket
calls via `sys.addaudithook`, and blocks filesystem writes/mutations outside
the workspace directory.
"""

from __future__ import annotations

import argparse
import builtins
import json
import os
import sys
from pathlib import Path
from typing import Any

_WRITE_OPEN_FLAGS = (
    getattr(os, "O_WRONLY", 0)
    | getattr(os, "O_RDWR", 0)
    | getattr(os, "O_CREAT", 0)
    | getattr(os, "O_TRUNC", 0)
    | getattr(os, "O_APPEND", 0)
)


def _is_within(path_str: str, allowed_roots: tuple[str, ...]) -> bool:
    if not path_str:
        return True
    norm = os.path.normcase(path_str)
    if norm in ("nul", "/dev/null", "/dev/stdout", "/dev/stderr"):
        return True
    try:
        resolved = os.path.realpath(path_str)
    except OSError:
        resolved = os.path.abspath(path_str)
    resolved_norm = os.path.normcase(resolved)
    for root in allowed_roots:
        root_norm = os.path.normcase(root)
        if resolved_norm == root_norm or resolved_norm.startswith(root_norm + os.sep):
            return True
    return False


def _mode_writes(mode: Any) -> bool:
    if isinstance(mode, str):
        return any(ch in mode for ch in ("w", "a", "x", "+"))
    if isinstance(mode, int):
        return bool(mode & _WRITE_OPEN_FLAGS)
    return False


def build_audit_hook(work_dir: Path, block_network: bool):
    resolved_root = os.path.realpath(str(work_dir))
    allowed_roots = (resolved_root,)

    def _check_write_path(candidate: Any, event: str) -> None:
        if candidate is None or isinstance(candidate, int):
            return
        if isinstance(candidate, (bytes, bytearray)):
            try:
                candidate = os.fsdecode(candidate)
            except Exception:
                raise PermissionError(f"{event}: invalid path") from None
        elif isinstance(candidate, os.PathLike):
            candidate = os.fspath(candidate)
            if isinstance(candidate, (bytes, bytearray)):
                candidate = os.fsdecode(candidate)
        if not isinstance(candidate, str):
            return
        if not _is_within(candidate, allowed_roots):
            raise PermissionError(
                f"{event}: filesystem write outside workspace is forbidden ({candidate})"
            )

    def hook(event: str, args: tuple[Any, ...]) -> None:
        # Unconditionally block spawning child processes or replacing the process.
        if event in (
            "subprocess.Popen",
            "os.system",
            "os.posix_spawn",
            "os.spawn",
            "os.spawnl",
            "os.spawnle",
            "os.spawnlp",
            "os.spawnlpe",
            "os.spawnv",
            "os.spawnve",
            "os.spawnvp",
            "os.spawnvpe",
            "os.fork",
            "os.forkpty",
            "os.exec",
            "os.execl",
            "os.execle",
            "os.execlp",
            "os.execlpe",
            "os.execv",
            "os.execve",
            "os.execvp",
            "os.execvpe",
            "pty.fork",
            "winreg.CreateKey",
            "winreg.DeleteKey",
            "winreg.DeleteValue",
            "winreg.SetValue",
        ):
            raise PermissionError(f"{event}: process execution is forbidden in Python workspace")

        # Network isolation when block_network is enabled.
        if block_network and (
            event in (
                "socket.connect",
                "socket.bind",
                "socket.getaddrinfo",
                "socket.getnameinfo",
                "socket.sendto",
                "socket.sendmsg",
                "urllib.Request",
                "http.client.connect",
            )
            or event.startswith("ftplib.")
            or event.startswith("smtplib.")
            or event.startswith("poplib.")
            or event.startswith("imaplib.")
        ):
            raise PermissionError(f"{event}: outbound network access is forbidden in Python workspace")

        # Contain filesystem mutations to work_dir.
        if event == "open" and len(args) >= 2:
            path_arg, mode_arg = args[0], args[1]
            if _mode_writes(mode_arg):
                _check_write_path(path_arg, event)
        elif event in (
            "os.remove",
            "os.unlink",
            "os.rmdir",
            "os.mkdir",
            "os.chmod",
            "os.chown",
            "shutil.rmtree",
        ) and args:
            _check_write_path(args[0], event)
        elif event in ("os.rename", "os.replace", "os.link", "os.symlink") and len(args) >= 2:
            _check_write_path(args[0], event)
            _check_write_path(args[1], event)

    return hook


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="SeraBot sandboxed Python workspace runner")
    parser.add_argument("--script", required=True, help="Path to Python script to run")
    parser.add_argument("--work-dir", required=True, help="Workspace root directory")
    parser.add_argument("--args-json", required=False, help="Optional path to JSON args file")
    parser.add_argument(
        "--block-network",
        default="1",
        choices=("0", "1"),
        help="Block outbound socket/network calls via sys.addaudithook (default 1)",
    )
    ns = parser.parse_args(argv)

    work_dir = Path(ns.work_dir).resolve()
    in_dir = work_dir / "in"
    out_dir = work_dir / "out"
    tmp_dir = work_dir / "tmp"
    in_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    tmp_dir.mkdir(parents=True, exist_ok=True)

    # Configure writable scratch directories inside work_dir before importing
    # packages like matplotlib that inspect MPLCONFIGDIR / TMPDIR.
    os.environ["HOME"] = str(tmp_dir)
    os.environ["USERPROFILE"] = str(tmp_dir)
    os.environ["TMPDIR"] = str(tmp_dir)
    os.environ["TEMP"] = str(tmp_dir)
    os.environ["TMP"] = str(tmp_dir)
    os.environ["MPLCONFIGDIR"] = str(tmp_dir / "mpl")
    os.environ["MPLBACKEND"] = "Agg"
    os.environ["SERABOT_WORK_DIR"] = str(work_dir)
    os.environ["SERABOT_IN_DIR"] = str(in_dir)
    os.environ["SERABOT_OUT_DIR"] = str(out_dir)
    (tmp_dir / "mpl").mkdir(parents=True, exist_ok=True)

    os.chdir(work_dir)

    script_path = Path(ns.script).resolve()
    source = script_path.read_text(encoding="utf-8")

    args_obj: Any = {}
    if ns.args_json:
        raw = Path(ns.args_json).read_text(encoding="utf-8")
        args_obj = json.loads(raw) if raw.strip() else {}

    compiled = compile(source, str(script_path.name), "exec")

    block_network = ns.block_network == "1"
    sys.addaudithook(build_audit_hook(work_dir, block_network=block_network))

    script_globals: dict[str, Any] = {
        "__name__": "__main__",
        "__file__": str(script_path),
        "__builtins__": builtins,
        "WORK_DIR": str(work_dir),
        "IN_DIR": str(in_dir),
        "OUT_DIR": str(out_dir),
        "ARGS": args_obj,
    }
    exec(compiled, script_globals, script_globals)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
