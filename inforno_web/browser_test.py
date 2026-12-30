"""Shared Playwright launcher for local release tests."""
import os
import re

# What only an encrypted Folio downloads. Tests of plain Folios watch that nothing
# like it is requested, and those of encrypted ones that it is.
ENCRYPTION = re.compile(r"inforno_rni_web(_bg\.wasm|\.js)|rni_worker\.js")


def launch(pw):
    engine = os.getenv("INFORNO_BROWSER", "chromium")
    headed = os.getenv("HEADED") == "1"
    if engine == "firefox":
        browser = pw.firefox.launch(headless=not headed)
    elif engine == "chromium":
        browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM"),
                                     headless=not headed, args=["--enable-unsafe-swiftshader"])
    else:
        raise ValueError("INFORNO_BROWSER must be chromium or firefox")
    print(engine, browser.version, flush=True)
    return browser
