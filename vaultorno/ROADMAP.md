# Vaultorno roadmap

## Optional browser support

`vaultorno_web` is a proposal for a browser extension and signed native
companion. The daemon currently serves native clients. Keep the existing
[trust model](DESIGN.md) and [disposable locker policy](README.md).
The [Inforno roadmap](../ROADMAP.md) must remain usable without this work.

1. **Define the boundary.** Model a compromised VPS, a hostile page,
   an outdated bundle and a malicious local client. A server cannot vouch
   for its own JavaScript. Origin checks alone grant no locker access.
2. **Prototype a trusted browser UI.** Package the executable web code in
   the independently installed extension and isolate it from page scripts.
   Review browser store policies before considering any external code.
   Keep publisher trust, update checks and revocation independent of the
   VPS. Never inject vault privileges into the ordinary website.
3. **Prototype the companion on Linux.** Use browser Native Messaging
   restricted to the intended extension. Use `vaultorno_client` from a
   signed native executable. Specify how it authenticates callers even
   when launched directly and separates applications and user accounts.
   A valid companion signature alone proves neither the caller nor the UI.
4. **Limit permissions.** Confirm the application, Folio and operation
   in trusted UI. Reject arbitrary secret reads, replay and cross-app
   requests. Keep reusable credentials away from page code. Make grants
   visible and revocable. Require a separate security review before use.
5. **Test recovery.** Remove the extension, expire the locker and replace
   the machine. A protected Folio must still open through an independent
   recovery method. Test both Firefox and Chromium.

No daemon network listener, server-held user secret or signing change
is part of the static web deployment.
