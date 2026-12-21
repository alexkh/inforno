# Inforno roadmap

Stage 3 is the baseline. The web app edits ordinary SQLite `.rno` Folios,
autosaves in IndexedDB and supports local import and download. These copies
are plaintext. No cloud provider, hardware unlock or extension is required.

## Immediate goals

1. **Stage 4.** Build a release-only static site for a privately managed VPS.
   Test at the origin root and under a directory. Keep deployment manual
   until approved. See [the deployment guide](BUILDING.md#vps-deployment).
2. **Stage 4.0.1.** The [standalone server](inforno_server/README.md) embeds
   the site and supports configurable ports, offline hosting and automatic
   HTTPS. Validate public certificate issuance and renewal before rollout.
3. **Stage 4.1.** [RNE draft 1](inforno_rne/FORMAT.md) has a shared codec
   and native and Chromium tests. Review before freezing v1. The desktop
   schema and the public web app still use ordinary .rno files.
4. **Stage 4.2.** Open, edit, autosave and download protected Folios on web
   and desktop with passphrase and recovery access. Verify both directions
   on real desktop fixtures. Require explicit consent for plaintext export.
5. **Stages 4.3 and 4.4.** Add optional desktop device unlock, then browser
   hardware unlock. Test lost credentials, a second device and recovery
   without a daemon. Track [vaultorno_web](vaultorno/ROADMAP.md) separately
   so users can always work without an extension.

## Stage 5 and beyond

Start Google Drive only after protected saves pass interoperability tests.
Use the narrow drive.file scope, an in-memory token and explicit connection.
Upload encrypted bytes only. Detect concurrent updates and retain local work
on conflict or token expiry. Ask before adding Google Picker. Evaluate other
providers such as Dropbox after the Drive path works.

Public deployment, release automation and signing changes require separate
approval. Completing a build does not authorize publication.
