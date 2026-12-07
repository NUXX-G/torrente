# Security policy

Torrente protects people's privacy, so we take reports seriously and handle them privately.

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private vulnerability reporting:
*Security → Report a vulnerability* on https://github.com/<USUARIO>/torrente
(direct link: `https://github.com/<USUARIO>/torrente/security/advisories/new`).

Please include the version (`torrente --version`), the platform, what an attacker can do
and how to reproduce it. If you prefer, describe the issue without a working exploit.

What to expect:
- an acknowledgement within 7 days;
- an assessment and a plan within 30 days;
- a fixed release, signed as usual, and a published advisory crediting you (unless you prefer
  not to be named). Please give us reasonable time before disclosing.

## Especially interesting

- Anything that sends traffic outside the I2P router's SAM bridge (or Tor, for the opt-in
  features), reveals the user's IP address, or resolves internet DNS.
- The kill switch not stopping traffic when the router or session goes down.
- Bypassing the quarantine, path traversal when writing downloaded files, or anything that
  opens or executes downloaded content.
- Remote control: authentication, CSRF, session handling.
- Update and install: accepting an unsigned, wrongly signed or older release.
- Memory exhaustion or crashes from network input (bencode, wire protocol, DHT, trackers, RSS).

## Supported versions

Only the latest release receives security fixes.

## Verifying releases

Every release ships `SHA256SUMS` signed with minisign. Public key:

```
RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu
```

See "Verifying a download" in the [README](README.md#verifying-a-download).
