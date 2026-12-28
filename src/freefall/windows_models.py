"""Windows provider checks. Only synthetic pixels are used before task consent."""

import asyncio
import io
import json
import os
import re
import secrets
import sys
from urllib.parse import urlsplit

import httpx

from . import catalog
from .config import DEFAULT_BASE_URLS, Config
from .providers import get_provider
from .types import Frame, Message

CLOUD = {"openai", "anthropic", "gemini", "openrouter", "deepseek", "vercel"}
MODEL = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._:/@+-]{0,159}")


def destination(vendor, custom):
    if vendor in CLOUD:
        return DEFAULT_BASE_URLS[vendor]
    if vendor == "chatgpt":
        return ""
    if vendor != "openai-compatible" or not custom.isascii() or "\\" in custom:
        raise ValueError
    url = urlsplit(custom)
    local = url.hostname in {"127.0.0.1", "::1", "localhost"}
    if not url.hostname or url.username is not None or url.fragment or url.query or any(c.isspace() for c in custom):
        raise ValueError
    if url.scheme != "https" and not (local and url.scheme == "http"):
        raise ValueError
    return custom.rstrip("/")


def progress(message):
    print(json.dumps({"progress": message}), flush=True)


async def sign_in(client):
    result = await client.request("account/login/start", {"type": "chatgpt"})
    url = result["authUrl"]
    login = result["loginId"]
    try:
        if urlsplit(url).netloc != "auth.openai.com" or not url.startswith("https://auth.openai.com/"):
            raise ValueError("Unexpected sign-in destination")
        os.startfile(url)
        progress("Waiting for ChatGPT sign-in")
        async with asyncio.timeout(240):
            while (event := await client.login_events.get()) is not None:
                if event.get("loginId") == login:
                    if event.get("success") is True:
                        client.account = (await client.request("account/read", {})).get("account")
                        if (client.account or {}).get("type") == "chatgpt":
                            return
                    break
        raise ValueError("Sign-in did not complete")
    except (Exception, asyncio.CancelledError):
        if not client.closed:
            await client.request("account/login/cancel", {"loginId": login}, timeout=3)
        raise


async def discover(vendor, url, key, cfg):
    headers = {"Authorization": "Bearer " + key} if key else {}
    if vendor == "anthropic":
        headers = {"x-api-key": key, "anthropic-version": "2023-06-01"}
    if vendor == "gemini":
        headers = {"x-goog-api-key": key}
    async with httpx.AsyncClient(timeout=15, follow_redirects=False) as client:
        reply = await client.get(url + "/models", headers=headers)
        reply.raise_for_status()
        data = reply.json()
    if vendor in {"openrouter", "vercel"}:
        return [m.id for m in catalog.parse(vendor, data) if m.drives_freefall()]
    if vendor == "gemini":
        return [
            m["name"].removeprefix("models/")
            for m in data["models"]
            if "generateContent" in m.get("supportedGenerationMethods", [])
        ]
    return [m["id"] for m in data["data"]]


async def check(spec, cfg):
    from PIL import Image

    colors = ["red", "blue", "yellow", "green"]
    tiles = [secrets.choice(colors) for _ in range(5)]
    image = Image.new("RGB", (500, 100))
    for i, color in enumerate(tiles):
        image.paste(color, (100 * i + 5, 5, 100 * (i + 1) - 5, 95))
    data = io.BytesIO()
    image.save(data, "JPEG")
    frame = Frame(data.getvalue(), 500, 100, 0)
    prompt = (
        "Read the five colored squares from left to right, including repeats. "
        "Return only five words chosen from red, blue, yellow, green."
    )
    adapter = get_provider(spec, cfg)
    result = "".join([part async for part in adapter.stream([Message("user", prompt)], images=[frame], max_tokens=256)])
    return re.findall(r"\b(red|blue|yellow|green)\b", result.lower()) == tiles


async def run(request):
    vendor, key = request["vendor"], request.get("key", "")
    if vendor == "ollama":
        from . import windows_local

        if "action" in request:
            return windows_local.manage(request)
        model = request["model"]
        if model not in windows_local.MODELS:
            raise ValueError
        job, worker, server = windows_local.start()
        try:
            os.environ["FREEFALL_OLLAMA_BASE_URL"] = server + "/v1"
            cfg = Config()
            cfg.key_envs["ollama"] = []
            if await check("ollama:" + model, cfg):
                return {"verified": model}
            return {"error": "Local screen support could not be verified."}
        finally:
            job.Close()
            worker.wait(timeout=10)
    url = destination(vendor, request.get("url", ""))
    if vendor in CLOUD and not key:
        return {"error": "Enter an API key."}
    cfg = Config()
    if vendor != "chatgpt":
        os.environ[f"FREEFALL_{vendor.upper().replace('-', '_')}_BASE_URL"] = url
        os.environ["DEW_PLANNER_KEY"] = key
        cfg.key_envs[vendor] = ["DEW_PLANNER_KEY"]
    model = request.get("model")
    if vendor == "chatgpt" and model is None:
        from .providers import chatgpt

        adapter = chatgpt.create("default", cfg)
        if not adapter.codex_bin:
            return {"error": "Install or update the official Codex app for Windows, then reconnect ChatGPT."}
        try:
            client = await adapter._client(sign_in=None if request.get("resume") else sign_in)
        except Exception:
            return {"error": "Could not connect to ChatGPT. Check Codex and retry sign-in."}
        progress("Loading ChatGPT models")
        names = set()
        cursor = None
        for _ in range(100):
            data = await client.request("model/list", {"cursor": cursor})
            for row in data["data"]:
                name = row.get("model") or row.get("id")
                if name and not row.get("hidden") and MODEL.fullmatch(name):
                    names.add(name)
            cursor = data.get("nextCursor")
            if not cursor:
                break
        if not names:
            return {"error": "No ChatGPT models available. Check your account."}
        return {"models": sorted(names), "url": ""}
    if model is None:
        names = sorted({m for m in await discover(vendor, url, key, cfg) if MODEL.fullmatch(m)})
        if not names:
            return {"error": "No eligible models were returned."}
        return {"models": names, "url": url}
    if not MODEL.fullmatch(model) or not await check(f"{vendor}:{model}", cfg):
        return {"error": "Screen support could not be verified. Choose a vision model."}
    return {"verified": model, "url": url}


async def main():
    from .providers import chatgpt

    try:
        async with asyncio.timeout(300):
            result = await run(json.load(sys.stdin))
    except Exception as exc:
        status = getattr(getattr(exc, "response", None), "status_code", None) or getattr(exc, "status", None)
        result = {
            "error": {
                401: "Sign-in or API key rejected.",
                403: "Model access denied.",
                429: "Rate limit or quota reached.",
            }.get(status, "Check the endpoint, model and sign-in.")
        }
    finally:
        await chatgpt.close_all()
    print(json.dumps(result))


if __name__ == "__main__":
    asyncio.run(main())
