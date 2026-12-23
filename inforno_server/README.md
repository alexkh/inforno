# Inforno Server

One executable serves Inforno Web at the origin root. Choose exactly one
mode. Run `inforno_server --help` for all options. No Nginx, Node, Python
or separate website directory is needed at runtime.

## Local use

~~~sh
./inforno_server --offline --port 9321
~~~

Open <http://127.0.0.1:9321/>. Without a port the default is 8080.
This mode makes no certificate requests. Use `--bind` with a specific
LAN address to expose the site to other devices. HTTP traffic is visible
and can be modified on the network. Use HTTPS for sensitive work.
Plain HTTP on non-loopback addresses can limit browser features.

For HTTPS without Internet access, supply the certificate chain and its
unencrypted PEM private key. Protect the key with filesystem permissions.
Use a certificate trusted by the client for the selected host.

~~~sh
./inforno_server --cert fullchain.pem --key privkey.pem --port 8443
~~~

The default is 8443 on loopback. Add `--bind` for LAN access. This mode
reads the files at startup. Restart after replacing the certificate.

## Let's Encrypt

Review the [subscriber agreement](https://letsencrypt.org/repository/)
before using domain mode. The ACME client agrees to the CA terms when
creating the account. Domain mode is public by default on IPv4. Set
`--bind` explicitly for another address. Only publish DNS records that
reach this listener. Use a dedicated origin for Inforno.

~~~sh
./inforno_server --domain "$DOMAIN" --staging --port 8443
~~~

Set DOMAIN to your DNS hostname alone. With port 8443, forward public TCP
443 to 8443 with TLS intact. The [TLS-ALPN-01 challenge](https://letsencrypt.org/docs/challenge-types/#tls-alpn-01-challenge)
requires public port 443 during issuance and renewal. Alternatively,
listen directly on 443 using the service below. No port 80 listener or
plain HTTP redirect is provided. Open an explicit HTTPS URL.

To send a second name to the same site, such as `www` to the bare domain,
add `--redirect-from www.example.org`. One certificate then covers both
names, and every request for the second name gets a permanent redirect
(308) to the same path on `--domain`. Browsers keep it for a day. Notes
then live under one origin only. The second name's DNS must reach this
listener too, because Let's Encrypt checks both names for the one
certificate. If it cannot, no certificate is issued for either name.

Staging certificates are untrusted. After testing, omit `--staging` for
production. Keep the process running with outbound HTTPS and DNS access.
The first TLS handshake may fail until issuance completes. Check stderr for
ACME status, issuance failures and cache errors. Monitor certificate expiry.

Keep the ACME account and private keys in a private, writable, persistent
directory outside any checkout. The default is `~/.local/state/inforno_server`.
Set `--cache` to override it. Use mode 0700 and a dedicated OS account.
Preserve the cache across binary upgrades. Staging and production use
separate entries. Never distribute this directory with the executable.

## Optional Linux service

The example unit uses a dynamic user, a private state directory and the
capability to bind port 443. Install the executable as
`/usr/local/bin/inforno_server` and the unit as
`/etc/systemd/system/inforno-server.service`. Create a root-owned
`/etc/inforno-server.env` with these two fields, replacing the example.
The optional `OPTIONS` line passes extra options, here a redirect from
`www`. Leave it out if you don't need it.

~~~text
DOMAIN=your-host.example
PORT=443
OPTIONS=--redirect-from www.your-host.example
~~~

The example unit uses production ACME. Only after deployment approval,
reload systemd and enable the service. Inspect logs with
`journalctl -u inforno-server`. No certificate is embedded in the binary.

## Operation and limitations

- The server serves only the embedded release files. No logins, uploads,
  account storage, Vaultorno access or Folio synchronization are provided.
  Any reachable visitor can open the app. Restrict access at the network
  boundary for a private installation.
- Notes are stored in the browser. Changing scheme, hostname **or port**
  selects a different browser origin. Download backups before a move.
  Current .rno files and local saves are plaintext.
- Rebuild after web or dependency changes. Each executable holds one
  asset version. After an upgrade, older tabs may need a reload to start
  a new worker or load optional fonts. Save edits before reloading.
- For an existing web server or a nested URL, the separate ZIP distribution
  remains available. See [BUILDING.md](../BUILDING.md#standalone-server).
