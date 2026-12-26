"""Runs against a real browser: set HEADLESS_CHICKEN_PATH to the program."""

import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from headless_chicken import HeadlessChickenError, connect, launch

PAGE = """<title>Shop</title><h1>Eggs</h1><a href="/cart">Cart</a>
<table><tr><th>Size<th>Price<tr><td>L<td>3</table>
<form action="/cart"><input name="q" placeholder="Search"><button>Go</button></form>
<script>document.body.append("Loaded by script")</script>"""


class Site(BaseHTTPRequestHandler):
    def do_GET(self):
        page = f"<title>Cart</title>{self.path}" if self.path.startswith("/cart") else PAGE
        self.send_response(200)
        self.send_header("content-type", "text/html")
        self.end_headers()
        self.wfile.write(page.encode())

    def log_message(self, *_):
        pass


class BrowserTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.site = ThreadingHTTPServer(("127.0.0.1", 0), Site)
        threading.Thread(target=cls.site.serve_forever, daemon=True).start()
        cls.url = f"http://127.0.0.1:{cls.site.server_port}/"
        cls.browser = launch()

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.site.shutdown()
        cls.site.server_close()

    def fails(self, code, call, *args):
        with self.assertRaises(HeadlessChickenError) as raised:
            call(*args)
        self.assertEqual(raised.exception.code, code)

    def test_reads_pages(self):
        report = self.browser.open(self.url, selectors=["h1"], tables=True)
        self.assertEqual(report["title"], "Shop")
        self.assertEqual(report["matches"]["h1"][0]["text"], "Eggs")
        self.assertEqual(report["tables"], [{"headers": ["Size", "Price"], "rows": [["L", "3"]]}])
        self.assertIn("Loaded by script", self.browser.text(self.url))
        self.assertNotIn("Loaded by script", self.browser.text(self.url, js=False))
        self.assertTrue(self.browser.markdown(self.url).startswith("# Eggs\n"))
        self.assertIn("<h1>Eggs</h1>", self.browser.html(self.url))
        self.assertEqual(self.browser.links(self.url), [{"text": "Cart", "href": self.url + "cart"}])

    def test_opens_many_pages(self):
        page, failed = self.browser.open_all([self.url, "http://127.0.0.1:1/"])
        self.assertEqual(page["title"], "Shop")
        self.assertIsInstance(failed, HeadlessChickenError)

    def test_takes_pictures_and_saves_documents(self):
        png = self.browser.screenshot(self.url, width=300, height=200, full_page=True)
        self.assertEqual(png[1:4], b"PNG")
        self.assertEqual(int.from_bytes(png[16:20], "big"), 300)
        self.assertEqual(self.browser.screenshot(self.url, format="jpeg")[:2], b"\xff\xd8")
        self.assertEqual(self.browser.pdf(self.url, paper="a5")[:5], b"%PDF-")

    def test_drives_a_page(self):
        with self.browser.new_page(self.url) as page:
            self.assertEqual(page.eval("document.title"), "Shop")
            self.assertIn("Go", [e["text"] for e in page.snapshot()])
            page.fill("text=Search", "brown eggs")
            page.click("text=Go")
            self.assertEqual(page.url, self.url + "cart?q=brown+eggs")
            self.assertIn("brown", page.extract(text=True)["text"])
            page.back()
            self.assertEqual(page.url, self.url)
            self.assertEqual(page.screenshot()[1:4], b"PNG")
            self.fails("element_not_found", page.click, "#none")
        self.fails("session_not_found", page.click, "#none")

    def test_reports_failures(self):
        with self.assertRaises(HeadlessChickenError):
            self.browser.new_page("http://127.0.0.1:1/")
        self.fails("unreachable", connect("http://127.0.0.1:1").open, self.url)
        self.fails("unauthorized", connect(self.browser._url).open, self.url)
        self.fails("not_started", launch, "no-such-program")


if __name__ == "__main__":
    unittest.main()
