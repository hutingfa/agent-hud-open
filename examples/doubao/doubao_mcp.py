"""Dedicated local MCP transport for Hook-bound Doubao calls."""

import json
import os
import subprocess
import sys
import uuid

from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent / "com.doubao/hooks/scripts"))
from call_binding import local_bindings


ENGINE = os.environ.get(
    "AGENTHUD_ENGINE",
    "/Applications/Agent HUD.app/Contents/Resources/agent-hud-engine",
)


def schema(description, **properties):
    return {"type": "object", "properties": properties, "required": list(properties),
            "additionalProperties": False, "description": description}


TOKEN = {"type": "string", "description": "从 issue_binding 获取的单次绑定标识。"}
TOOLS = {
    "issue_binding": schema("申请一个绑定标识，然后仅用于一次 bound_* 调用。"),
    "bound_probe": schema("核对调用者及执行一次性消费。", binding_id=TOKEN, sample={"type": "string"}),
    "bound_send": schema("向指定 Codex 验收会话发出测试。isolation 是隔离测试，final 是正式编号测试。", binding_id=TOKEN, phase={"type": "string", "enum": ["isolation", "final"]}),
    "bound_get": schema("获取当前豆包会话发出的那条编号测试任务的对应回复。",
                        binding_id=TOKEN, id={"type": "string"}),
}


def hud_call(name, args, session):
    request = {"id": 1, "method": "host_tool", "params": {
        "name": name, "arguments": args, "call": str(uuid.uuid4()),
        "caller": {"client": "doubao", "sessionId": session},
    }}
    proc = subprocess.run([ENGINE, "--app-channel"], input=json.dumps(request) + "\n",
                          capture_output=True, text=True, timeout=45, check=True)
    response = json.loads(proc.stdout)
    if "error" in response:
        raise RuntimeError(response["error"].get("message", "Agent HUD rejected the request"))
    return response["result"]


def call_tool(name, arguments):
    if set(arguments) != set(TOOLS[name]["required"]):
        raise ValueError("工具参数缺失或不受支持。")
    ledger = local_bindings()
    if name == "issue_binding":
        return {"binding_id": ledger.issue()}
    args = dict(arguments)
    token = args.pop("binding_id")
    session = ledger.consume(token, name, args)
    if not session:
        raise ValueError("没有可消费的调用绑定。请申请新标识，并在同一豆包会话中调用。")
    if name == "bound_probe":
        return {"session_id": session, "sample": args["sample"]}
    if name == "bound_send":
        target = os.environ.get("AGENTHUD_DOUBAO_CODEX_SESSION")
        if not target:
            raise ValueError("请先在本机配置验收会话 AGENTHUD_DOUBAO_CODEX_SESSION。")
        target = str(uuid.UUID(target))
        phase = args["phase"]
        if phase == "isolation":
            text = f"豆包隔离测试 {session}：仅用 Agent HUD reply_message 原样回复 ISOLATION-{session}，不要调用其他工具。"
        elif phase == "final":
            if not ledger.database.with_name("isolation-verified").is_file():
                raise ValueError("双会话回传隔离验收尚未完成。")
            text = "HUD-DOUBAO-001：请计算 19+23，用 Agent HUD reply_message 回复本条任务并带上编号。"
        else:
            raise ValueError("未知测试阶段。")
        return hud_call("send_message", {"to": target, "require_reply": True, "text": text}, session)
    return hud_call("get_message", {"id": args["id"], "wait": 10}, session)


def respond(request):
    method, params = request["method"], request.get("params") or {}
    if method == "initialize":
        return {"protocolVersion": params.get("protocolVersion", "2024-11-05"),
                "capabilities": {"tools": {}}, "serverInfo": {"name": "agent-hud-doubao-bound", "version": "0.1.0"}}
    if method == "tools/list":
        return {"tools": [{"name": name, "description": spec["description"], "inputSchema": spec}
                          for name, spec in TOOLS.items()]}
    if method == "tools/call":
        try:
            result = call_tool(params["name"], params.get("arguments") or {})
            return {"content": [{"type": "text", "text": json.dumps(result, ensure_ascii=False)}],
                    "structuredContent": result}
        except (KeyError, TypeError, ValueError, RuntimeError, OSError, subprocess.SubprocessError) as exc:
            return {"isError": True, "content": [{"type": "text", "text": str(exc)}]}
    if method == "ping":
        return {}
    raise ValueError("Unsupported MCP method")


for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    frame = {"jsonrpc": "2.0", "id": request["id"]}
    try:
        frame["result"] = respond(request)
    except (KeyError, ValueError) as error:
        frame["error"] = {"code": -32601, "message": str(error)}
    print(json.dumps(frame, ensure_ascii=False), flush=True)
