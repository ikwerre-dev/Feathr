# Headless Chicken for Python

Client for the [Headless Chicken](https://github.com/ikwerre-dev/headless-chicken)
headless browser. No dependencies; needs Python 3.10 or newer and the
`headless-chicken` program.

```python
from headless_chicken import launch

with launch() as browser:  # or connect("http://127.0.0.1:7070", token=...)
    print(browser.markdown("https://example.com"))

    report = browser.open("https://example.com", selectors=["h1"], links=True)
    open("page.png", "wb").write(browser.screenshot("https://example.com", full_page=True))
    open("page.pdf", "wb").write(browser.pdf("https://example.com", paper="a4"))

    # Drive a live page.
    with browser.new_page("https://quotes.toscrape.com/login") as page:
        page.fill("#username", "ada")
        page.fill("#password", "secret")
        page.click("text=Login")
        quotes = page.extract([".quote .text"])["matches"]
```

`launch` runs the program named by `path`, the variable `HEADLESS_CHICKEN_PATH`
or `headless-chicken`. Failures are `HeadlessChickenError`s with a stable
`code`, such as `timeout` or `element_not_found`.

## Development

```bash
HEADLESS_CHICKEN_PATH=../../target/release/headless-chicken python -m unittest discover tests
```
