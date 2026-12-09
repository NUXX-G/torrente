# Security policy

Torrente protects people's privacy, so we take reports seriously and handle them privately.

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private vulnerability reporting:
*Security → Report a vulnerability* on https://github.com/NUXX-G/torrente
(direct link: `https://github.com/NUXX-G/torrente/security/advisories/new`).

Please include the version (`torrente --version`), the platform, what an attacker can do
and how to reproduce it. If you prefer, describe the issue without a working exploit.

What to expect:
- an acknowledgement within 7 days;
- an assessment and a plan within 30 days;
- a fixed release, signed as usual, and a published advisory crediting you (unless you prefer
  not to be named). Please give us reasonable time before disclosing.

## Especially interesting

- For a torrent on I2P: anything that sends traffic outside the router's SAM bridge (or Tor,
  for the opt-in features), reveals the user's IP address, or resolves internet DNS.
- A torrent reaching the normal network without the user's choice, or using both networks
  at once; anything that links the I2P identity to the normal-network one (for example,
  probing from the normal network whether a torrent is open on I2P).
- On the normal network: traffic that bypasses the configured route (bound address, proxy or
  Tor), names resolved locally when they should go through the proxy, connections to local
  network addresses, ports left open when no torrent uses it.
- A kill switch not stopping traffic when the router, the session or the route goes down.
- Anything of Torrente that keeps running, or keeps a port open, after it exits.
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
