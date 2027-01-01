import json
import re
import sys

from call_binding import local_bindings


def main():
    event = json.load(sys.stdin)
    if event.get("hook_event_name") != "PreToolUse":
        return
    name = event.get("tool_name", "").rsplit("__", 1)[-1]
    if name not in {"bound_probe", "bound_send", "bound_get"}:
        return
    arguments = dict(event.get("tool_input") or {})
    token = arguments.pop("binding_id", "")
    session = event.get("session_id", "")
    call = event.get("tool_use_id", "")
    try:
        bound = (
            isinstance(token, str)
            and isinstance(session, str)
            and isinstance(call, str)
            and re.fullmatch(r"[0-9]{10,30}", session)
            and local_bindings().bind(token, session, call, name, arguments)
        )
    except Exception:
        bound = False
    if not bound:
        print(json.dumps({"decision": "block", "reason": "Agent HUD 调用绑定无效，请申请新标识。"}))


if __name__ == "__main__":
    main()
