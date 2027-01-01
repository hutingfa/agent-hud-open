"""Local prototype for binding a Doubao PreToolUse event to one MCP call."""

import json
import os
import secrets
import sqlite3
import stat
import time
from contextlib import closing
from pathlib import Path

TTL_SECONDS = 120
ALLOWED_TOOLS = {"bound_probe", "bound_send", "bound_get"}


def arguments_json(arguments):
    return json.dumps(arguments, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def local_bindings():
    root = Path("/tmp") / f"agent-hud-doubao-{os.getuid()}"
    root.mkdir(mode=0o700, exist_ok=True)
    return CallBindings(root / "calls.sqlite")


class CallBindings:
    def __init__(self, database):
        self.database = Path(database)
        directory = self.database.parent.lstat()
        if not stat.S_ISDIR(directory.st_mode) or directory.st_uid != os.getuid() or directory.st_mode & 0o077:
            raise PermissionError("The binding directory must be private to the current user.")
        fd = os.open(self.database, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "rb") as handle:
            info = os.fstat(handle.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise PermissionError("The binding database must be private to the current user.")
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("""
                CREATE TABLE IF NOT EXISTS bindings (
                    token TEXT PRIMARY KEY,
                    expires REAL NOT NULL,
                    session TEXT,
                    hook_call TEXT,
                    tool TEXT,
                    arguments TEXT,
                    consumed INTEGER NOT NULL DEFAULT 0,
                    UNIQUE (session, hook_call)
                )
            """)

    def issue(self):
        token = secrets.token_urlsafe(24)
        now = time.time()
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("DELETE FROM bindings WHERE expires <= ?", (now,))
            db.execute("INSERT INTO bindings (token, expires) VALUES (?, ?)",
                       (token, now + TTL_SECONDS))
        return token

    def bind(self, token, session, hook_call, tool, arguments):
        if tool not in ALLOWED_TOOLS or not session or not hook_call:
            return False
        try:
            with closing(sqlite3.connect(self.database)) as db, db:
                update = db.execute("""
                    UPDATE bindings SET session = ?, hook_call = ?, tool = ?, arguments = ?
                    WHERE token = ? AND expires > ? AND session IS NULL AND consumed = 0
                """, (session, hook_call, tool, arguments_json(arguments), token, time.time()))
                return update.rowcount == 1
        except sqlite3.IntegrityError:
            return False

    def consume(self, token, tool, arguments):
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("BEGIN IMMEDIATE")
            record = db.execute("""
                SELECT session FROM bindings
                WHERE token = ? AND expires > ? AND tool = ? AND arguments = ?
                AND consumed = 0 AND session IS NOT NULL
            """, (token, time.time(), tool, arguments_json(arguments))).fetchone()
            if record is None:
                return None
            db.execute("UPDATE bindings SET consumed = 1 WHERE token = ?", (token,))
            return record[0]
