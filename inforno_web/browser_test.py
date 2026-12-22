"""Shared Playwright launcher for local release tests."""
import os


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
