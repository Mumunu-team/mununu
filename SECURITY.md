# Security policy

## Reporting a vulnerability

Report a vulnerability privately, through GitHub's private vulnerability reporting:
<https://github.com/Mumunu-team/mununu/security/advisories/new> (the repository's **Security** tab,
**Report a vulnerability**). Do not open a public issue or pull request for it.

Say what you can of: the version or commit (`mununu --version`), the command line or the HTTP
request, the input that triggers it, and what an attacker gains. A small input that reproduces it
is the most useful thing you can send.

The maintainer acknowledges a report in the advisory, works on the fix there, and publishes the
advisory with the release that carries the fix. The reporter is credited in it unless they ask not
to be.

## What counts

mununu reads designs, models, sidecars and configuration files, runs external tools as
subprocesses, and can serve an HTTP API (`mununu server`) and an MCP endpoint (`mununu mcp`).
Reports in scope include: code execution, or a file read or written outside the paths a caller
named, through a crafted input or request; a request that makes the server run or read what its
configuration does not allow; a crash or unbounded resource use of the server from a request.

A wrong verdict (a property reported as holding that does not hold, or the reverse) is a
soundness defect, not a vulnerability: open a public issue with the input.

## Supported versions

Security fixes go to the latest release only: a fix is made on `main` and shipped as a new release.
There are no backports to earlier releases.
