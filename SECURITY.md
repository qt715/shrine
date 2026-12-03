# Security

Please report vulnerabilities privately through GitHub's [security advisory form](https://github.com/qt715/shrine/security/advisories/new) rather than a public issue. Include the Shrine version or commit, what an attacker can do, and steps to reproduce. You'll get a reply within a week.

In scope: anything that lets someone read or change another player's account, scores or messages, run code on the server, read files, reach internal network addresses, or take the server down with little effort.

Notes for reporters:

- Passwords are stored as salted Argon2id hashes. osu!stable sends only the MD5 of the password, so that MD5 is what gets hashed; this is a protocol constraint, not a bug.
- Shrine trusts `X-Forwarded-For` only with `behind_proxy = true`, which assumes nothing but the proxy can reach its port.
