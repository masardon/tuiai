"""TuiAi HTTP daemon client example.

Usage:
  python3 tuiai_client.py models
  python3 tuiai_client.py chat "hello" --session demo
  python3 tuiai_client.py chat "touch a.txt" --build --session demo

Requires: python3 + requests. Token resolution order: --token,
$TUIAI_TOKEN, then the "token" field in the TuiAi config.
"""

import argparse
import json
import os
import sys

import requests


def config_dir():
    return os.environ.get("TUIAI_CONFIG_DIR") or os.path.join(
        os.path.expanduser("~"), ".config", "tuiai"
    )


def token_from_config():
    path = os.path.join(config_dir(), "config.json")
    try:
        with open(path) as f:
            return json.load(f).get("token", "")
    except (OSError, ValueError):
        return ""


class Tuiai:
    def __init__(self, token=None, base="http://127.0.0.1:8787"):
        self.base = base.rstrip("/")
        self.token = token or os.environ.get("TUIAI_TOKEN") or token_from_config()
        if not self.token:
            sys.exit("error: no token (--token, $TUIAI_TOKEN, or config.json)")

    @property
    def headers(self):
        return {"Authorization": f"Bearer {self.token}"}

    def models(self):
        r = requests.get(f"{self.base}/models", headers=self.headers, timeout=30)
        r.raise_for_status()
        return r.json()

    def decide(self, confirm_id, approved):
        r = requests.post(
            f"{self.base}/confirm/{confirm_id}",
            headers=self.headers,
            json={"approved": approved},
            timeout=30,
        )
        r.raise_for_status()

    def chat(
        self,
        prompt,
        session=None,
        build=False,
        model=None,
        auto_approve=False,
        resume=None,
        on_event=None,
        confirm=None,
    ):
        body = {"prompt": prompt, "build": build, "auto_approve": auto_approve}
        if session:
            body["session"] = session
        if model:
            body["model"] = model
        if resume is not None:
            body["resume"] = resume
        text = []
        with requests.post(
            f"{self.base}/chat",
            headers=self.headers,
            json=body,
            stream=True,
            timeout=(5, None),
        ) as r:
            r.raise_for_status()
            event = None
            for line in r.iter_lines(decode_unicode=True):
                if not line:
                    continue
                if line.startswith("event:"):
                    event = line[6:].strip()
                    continue
                if not line.startswith("data:") or event != "agent":
                    continue
                ev = json.loads(line[5:])
                kind = ev.get("type")
                if kind == "text_delta":
                    text.append(ev.get("text", ""))
                elif kind == "confirm_required":
                    calls = ev.get("calls", [])
                    for call in calls:
                        print(
                            f"\n[confirm] {call.get('name')}: {call.get('summary')}",
                            file=sys.stderr,
                        )
                    allowed = (
                        confirm(calls)
                        if confirm
                        else input("approve? [y/N] ").strip().lower() == "y"
                    )
                    self.decide(ev["id"], allowed)
                if on_event:
                    on_event(ev)
                if kind in ("turn_end", "fatal"):
                    break
        return "".join(text)


def main():
    ap = argparse.ArgumentParser(description="TuiAi daemon client example")
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    ap.add_argument("--token", default=None)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("models")
    chat = sub.add_parser("chat")
    chat.add_argument("prompt")
    chat.add_argument("--session")
    chat.add_argument("--model")
    chat.add_argument("--build", action="store_true")
    chat.add_argument("--auto-approve", action="store_true")
    chat.add_argument(
        "--no-resume", action="store_true", help="start a fresh session under the tag"
    )
    chat.add_argument("--yes", action="store_true", help="approve all confirmations")
    args = ap.parse_args()

    client = Tuiai(token=args.token, base=args.base)
    if args.cmd == "models":
        print(json.dumps(client.models(), indent=2))
        return
    confirm = lambda calls: True if args.yes else None
    reply = client.chat(
        args.prompt,
        session=args.session,
        build=args.build,
        model=args.model,
        auto_approve=args.auto_approve,
        resume=False if args.no_resume else None,
        confirm=confirm if args.yes else None,
    )
    print(f"\n{reply}")


if __name__ == "__main__":
    main()
