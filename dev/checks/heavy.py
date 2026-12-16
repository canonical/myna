#!/usr/bin/env python3
"""Exec a command under the host-wide heavy-build flock, inherited by children."""

import fcntl
import os
import stat
import sys
from pathlib import Path

DEFAULT_LOCK = "/var/tmp/myna-heavy-build.lock"  # noqa: S108 - shared host lock inode; approval in lint-suppressions.toml
FD_ENV = "MYNA_HEAVY_LOCK_FD"


class HeavyLock:
    """Keep one inode locked across worktrees, users and nested Make commands.

    Never unlink the lock: a replacement inode would admit concurrent builds.
    The descriptor survives exec, so a killed wrapper cannot release the lock
    while its build is still running. An inherited descriptor is accepted only
    if it names the configured lock inode.
    """

    def __init__(self, path: Path):
        self.path = path
        self.fd = None
        self.owned = False

    def __enter__(self):
        inherited = os.environ.get(FD_ENV)
        if inherited:
            try:
                fd = int(inherited)
                st = self.path.lstat()
                if stat.S_ISREG(st.st_mode) and os.path.samestat(os.fstat(fd), st):
                    # A fabricated environment marker is not a held lock.
                    # flock on a genuinely inherited open description is
                    # reentrant; otherwise acquire it before proceeding.
                    fcntl.flock(fd, fcntl.LOCK_EX)
                    os.set_inheritable(fd, True)
                    self.fd = fd
                    return self
            except (ValueError, OSError):
                pass
        try:
            # Open existing files without O_CREAT for Linux protected_regular
            # in sticky directories. Creation is exclusive and symlinks fail.
            flags = os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK
            try:
                fd = os.open(self.path, flags)
            except FileNotFoundError:
                try:
                    # This wrapper is single-threaded. Set permissions at
                    # creation, not in a later chmod that races other users.
                    mask = os.umask(0)
                    try:
                        fd = os.open(self.path, flags | os.O_CREAT | os.O_EXCL, 0o666)
                    finally:
                        os.umask(mask)
                except FileExistsError:
                    fd = os.open(self.path, flags)
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                os.close(fd)
                raise OSError("lock must be a regular file")
        except OSError as error:
            raise ValueError(
                f"cannot open heavy-build lock {self.path}: {error}; "
                "set MYNA_HEAVY_LOCK to a shared writable file"
            ) from error
        self.fd = fd
        self.owned = True
        try:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print(
                    f"heavy: waiting for host lock {self.path}",
                    file=sys.stderr,
                    flush=True,
                )
                fcntl.flock(fd, fcntl.LOCK_EX)
            os.set_inheritable(fd, True)
        except BaseException:
            os.close(fd)
            self.fd = None
            raise
        return self

    def __exit__(self, *_):
        if self.owned and self.fd is not None:
            os.close(self.fd)
            self.fd = None


def main(argv: list[str]) -> int:
    command = argv[1:] if argv[:1] == ["--"] else argv
    if not command:
        print("usage: heavy.py -- COMMAND [ARG ...]", file=sys.stderr)
        return 2
    path = Path(os.environ.get("MYNA_HEAVY_LOCK", DEFAULT_LOCK)).absolute()
    try:
        with HeavyLock(path) as lock:
            env = dict(os.environ, MYNA_HEAVY_LOCK=str(path), MYNA_HEAVY_LOCK_FD=str(lock.fd))
            os.execvpe(command[0], command, env)  # noqa: S606 - wrapper execs operator argv; approval in lint-suppressions.toml
    except (ValueError, OSError) as error:
        print(f"heavy: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
