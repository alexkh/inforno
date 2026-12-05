# Security

vaultorno decides which programs may read a user's API keys, so a flaw in
it matters. Please report one privately before telling anyone else.

## Reporting

Use GitHub's private vulnerability reporting on the repository (the
**Security** tab, then **Report a vulnerability**), or write to
<SECURITY CONTACT>. Say which version or commit you looked at, what an
attacker needs, and what they get. A proof of concept helps but isn't
required.

You will get an answer within a week. Fixes are released as soon as they
are ready, and the advisory names you unless you'd rather it didn't.

## Supported versions

Only the latest 0.x release gets fixes. Before 1.0, a fix may need a
breaking release.

## Scope

`DESIGN.md` §2 says what vaultorno protects against and what it doesn't.
A way to get around something in the first list is a vulnerability, for
example:

- a program running as the user reading or changing another app's
  lockers, or getting the daemon's half of an app's key;
- the daemon, its user or its state learning a locker's contents;
- a binary using a locker its statement or manifest doesn't grant, or
  outliving its statement;
- a link or file planted in the state folder steering root's admin
  commands elsewhere;
- the daemon's master key or halves reaching swap while `vaultorno
  status` reports its memory locked.

Things the second list already names aren't, for example root or an
account that can become root (sudo, su, polkit, `docker`), a
compromised genuine binary, swap or hibernation that isn't encrypted, or
Windows' same-user memory access.

## Status

vaultorno is pre-1.0 and has not been independently audited. It runs on
Linux with systemd only.
