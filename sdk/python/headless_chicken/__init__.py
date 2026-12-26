"""Client for the Headless Chicken headless browser.

``launch`` starts the browser on this computer; ``connect`` uses a server that
is already running. Both give the same ``Browser``::

    from headless_chicken import launch

    with launch() as browser:
        print(browser.markdown("https://example.com"))
        with browser.new_page("https://example.com") as page:
            page.click("text=More information")
            print(page.url)

Options are the ones of the HTTP API: ``wait_for``, ``full_page``, ``js`` and so
on. Reports are dictionaries with the API's fields.
"""

from __future__ import annotations

import atexit
import base64
import json
import os
import re
import secrets
import subprocess
import threading
import urllib.error
import urllib.request
from collections.abc import Iterable, Sequence
from typing import Any

__all__ = ["Browser", "HeadlessChickenError", "Page", "connect", "launch"]
__version__ = "0.1.0"


class HeadlessChickenError(Exception):
    """A failure, with the stable ``code`` the server gives it."""

    def __init__(self, code: str, message: str, status: int | None = None) -> None:
        super().__init__(message)
        self.code = code
        self.status = status


def connect(
    url: str = "http://127.0.0.1:7070", *, token: str | None = None, timeout: float = 120
) -> Browser:
    """Uses a server that is already running."""
    return Browser(url, token=token, timeout=timeout)


def launch(path: str | None = None, *, args: Sequence[str] = (), timeout: float = 120) -> Browser:
    """Starts a browser on this computer. ``close`` ends it.

    ``path`` is the program; by default the variable ``HEADLESS_CHICKEN_PATH``
    or ``headless-chicken``. ``args`` are more arguments of
    ``headless-chicken serve``, such as ``--proxy``.
    """
    program = path or os.environ.get("HEADLESS_CHICKEN_PATH") or "headless-chicken"
    token = secrets.token_hex(16)
    try:
        process = subprocess.Popen(
            [program, "serve", "--addr", "127.0.0.1:0", *args],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            env={**os.environ, "HEADLESS_CHICKEN_TOKEN": token, "NO_COLOR": "1"},
            text=True,
            errors="replace",
        )
    except OSError as error:
        hint = f"cannot start {program!r}: {error}; install it or set HEADLESS_CHICKEN_PATH"
        raise HeadlessChickenError("not_started", hint) from error
    assert process.stderr is not None
    said: list[str] = []
    for line in process.stderr:
        said.append(line)
        plain = re.sub(r"\x1b\[\d*m", "", line)
        if found := re.search(r"listening.*?(127\.0\.0\.1:\d+)", plain):
            break
    else:
        process.wait()
        process.stderr.close()
        raise HeadlessChickenError("not_started", "".join(said) or "it stopped")
    # Keep reading, or the program would wait for room to write.
    log = process.stderr

    def drain() -> None:
        with log:
            for _ in log:
                pass

    reader = threading.Thread(target=drain, daemon=True)
    reader.start()
    browser = Browser(f"http://{found[1]}", token=token, timeout=timeout, process=process)
    browser._reader = reader
    return browser


class Browser:
    """Opens pages, takes pictures, and hands out live pages."""

    def __init__(
        self,
        url: str,
        *,
        token: str | None = None,
        timeout: float = 120,
        process: subprocess.Popen[str] | None = None,
    ) -> None:
        self._url = url.rstrip("/")
        self._token = token
        self._timeout = timeout
        self._process = process
        self._reader: threading.Thread | None = None
        # Requests to the browser itself never go through a proxy.
        self._http = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        if process:
            atexit.register(self.close)

    def open(self, url: str, **options: Any) -> dict[str, Any]:
        """Opens a page, runs its scripts and reports on it.

        Ask for ``selectors``, ``links``, ``text``, ``html``, ``markdown``,
        ``tables`` or ``metadata``.
        """
        return self._json("POST", "/v1/open", {"url": url, **options})

    def open_all(
        self, urls: Iterable[str], **options: Any
    ) -> list[dict[str, Any] | HeadlessChickenError]:
        """Opens many pages at once. Results are in order; failures are errors."""
        answer = self._json("POST", "/v1/batch", {"urls": list(urls), **options})
        return [
            item.get("report")
            or HeadlessChickenError(item["error"]["code"], item["error"]["message"])
            for item in answer["results"]
        ]

    def markdown(self, url: str, **options: Any) -> str:
        """The page as Markdown."""
        return self.open(url, markdown=True, **options)["markdown"]

    def text(self, url: str, **options: Any) -> str:
        """The visible text."""
        return self.open(url, text=True, **options)["text"]

    def html(self, url: str, **options: Any) -> str:
        """The HTML after the page's scripts ran."""
        return self.open(url, html=True, **options)["html"]

    def links(self, url: str, **options: Any) -> list[dict[str, str]]:
        """Every link, with its whole address."""
        return self.open(url, links=True, **options)["links"]

    def screenshot(self, url: str, **options: Any) -> bytes:
        """A picture: ``width``, ``height``, ``full_page``, ``scale``,
        ``zoom``, ``mobile``, ``format`` (``png`` or ``jpeg``), ``quality``."""
        return self._send("POST", "/v1/screenshot", {"url": url, **options})

    def pdf(self, url: str, **options: Any) -> bytes:
        """A PDF document: ``paper``, ``landscape``, ``margin``, ``width``."""
        return self._send("POST", "/v1/pdf", {"url": url, **options})

    def new_page(self, url: str | None = None, **options: Any) -> Page:
        """A live page to click and type in, opened at ``url`` if given."""
        body = {} if url is None else {"url": url, **options}
        answer = self._json("POST", "/v1/sessions", body)
        page = Page(self, answer["id"])
        step = answer.get("step")
        if step and step.get("error"):
            page.close()
            raise HeadlessChickenError(step["error"]["code"], step["error"]["message"])
        if step:
            page.url = step["url"]
        return page

    def close(self) -> None:
        """Ends the browser, if ``launch`` started it."""
        process, self._process = self._process, None
        if process:
            atexit.unregister(self.close)
            process.terminate()
            process.wait()
            if self._reader:
                self._reader.join()

    def __enter__(self) -> Browser:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def _json(self, method: str, path: str, body: dict[str, Any] | None = None) -> Any:
        answer = self._send(method, path, body)
        return json.loads(answer) if answer else None

    def _send(self, method: str, path: str, body: dict[str, Any] | None = None) -> bytes:
        headers = {"content-type": "application/json"} if body is not None else {}
        if self._token:
            headers["authorization"] = f"Bearer {self._token}"
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self._url + path, data, headers, method=method)
        try:
            with self._http.open(request, timeout=self._timeout) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            with error:
                answer = error.read().decode(errors="replace")
            try:
                told = json.loads(answer)["error"]
                code, message = told["code"], told["message"]
            except (ValueError, KeyError, TypeError):
                # Not from the browser, but from something in front of it.
                code, message = "http_error", answer[:500] or f"HTTP {error.code}"
            raise HeadlessChickenError(code, message, error.code) from None
        except TimeoutError:
            message = "the browser took too long to answer"
            raise HeadlessChickenError("timeout", message) from None
        except OSError as error:
            message = f"no browser at {self._url}: {error}"
            raise HeadlessChickenError("unreachable", message) from error


class Page:
    """A live page.

    Selectors are CSS, or ``text=…`` for visible text, a label or a
    placeholder. Steps that fail raise a ``HeadlessChickenError``.
    """

    def __init__(self, browser: Browser, id: str) -> None:
        self._browser = browser
        self._id: str = id
        self._open = True
        #: Where the page is after the last step.
        self.url = "about:blank"

    def _do(self, action: str, **fields: Any) -> dict[str, Any]:
        path = f"/v1/sessions/{self._id}/steps"
        result = self._browser._json("POST", path, {"action": action, **fields})
        self.url = result.get("url") or self.url
        if error := result.get("error"):
            raise HeadlessChickenError(error["code"], error["message"])
        return result

    def goto(self, url: str, **options: Any) -> dict[str, Any]:
        return self._do("goto", url=url, **options)

    def back(self) -> dict[str, Any]:
        return self._do("back")

    def click(self, selector: str) -> dict[str, Any]:
        return self._do("click", selector=selector)

    def hover(self, selector: str) -> dict[str, Any]:
        return self._do("hover", selector=selector)

    def type(self, selector: str, text: str) -> dict[str, Any]:
        """Types after what the field already has."""
        return self._do("type", selector=selector, text=text)

    def fill(self, selector: str, text: str) -> dict[str, Any]:
        """Replaces what the field has."""
        return self._do("fill", selector=selector, text=text)

    def select(self, selector: str, value: str) -> dict[str, Any]:
        """Chooses an option by its value or text."""
        return self._do("select", selector=selector, value=value)

    def check(self, selector: str) -> dict[str, Any]:
        return self._do("check", selector=selector)

    def uncheck(self, selector: str) -> dict[str, Any]:
        return self._do("uncheck", selector=selector)

    def press(self, key: str, selector: str | None = None) -> dict[str, Any]:
        """Presses a key such as ``Enter``, on an element or the focused one."""
        return self._do("press", key=key, selector=selector)

    def submit(self, selector: str) -> dict[str, Any]:
        return self._do("submit", selector=selector)

    def scroll(self) -> dict[str, Any]:
        return self._do("scroll")

    def wait(self, wait_for: str | None = None, wait_ms: int | None = None) -> dict[str, Any]:
        """Keeps the page running until a selector matches, or for some time."""
        return self._do("wait", wait_for=wait_for, wait_ms=wait_ms)

    def eval(self, script: str) -> Any:
        """Runs JavaScript in the page and returns its value."""
        return self._do("eval", script=script).get("value")

    def extract(self, selectors: Sequence[str] = (), **what: bool) -> dict[str, Any]:
        """Reads data from the page as it is now, like ``Browser.open``."""
        return self._do("extract", selectors=list(selectors), **what)

    def snapshot(self) -> list[dict[str, Any]]:
        """What a visitor can click or fill in, with selectors."""
        return self._do("snapshot").get("elements") or []

    def screenshot(self, **options: Any) -> bytes:
        return base64.b64decode(self._do("screenshot", **options)["png_base64"])

    def close(self) -> None:
        if self._open:
            self._open = False
            self._browser._json("DELETE", f"/v1/sessions/{self._id}")

    def __enter__(self) -> Page:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()
