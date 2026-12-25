# Sumi Technical Reference

Use these existing sources to look up a term, path or rule. For a guarantee,
check its scope and status before relying on it.

1. Resolve a product or service name in [Sumi names](../names.md).
2. Locate a path or service in the [file hierarchy](../hierarchy.md).
3. Look up the relevant identifier in the [system invariants](../invariants.md).
   Read the status key first. A measured margin alone establishes no bound.
4. For ARM-specific rules, consult the [platform invariants](../arm64.md#platform-invariants).

## Date and time

- [Rule X11](../invariants.md#9-hardware): the system calls `wall_clock_get` (84)
  and `wall_clock_set` (85), their errors, the clock authority and who holds it.
- [System call names](../naming-inventory.md) and the grant `clock_authority`.
- [Rule X12](../invariants.md#9-hardware): how the rate of the clock is found at startup, how exact
  it is, and what the log says when it is not sure.
- [`/dev/rtc0`](../hierarchy.md#devices-services-and-administration-not-files), the hardware clock.

## File recovery

[Look up kura restore options, records and exit codes](kurafs/file-recovery.md).

## Independent recovery

[Recovery commands and permissions](kurafs/independent-recovery.md).

## Space and storage alerts

[Space diagnostics and alert timing](kurafs/space-and-alerts.md).

## KuraFS qualification

[kura-qualify](kurafs/qualification.md).

## Files

[The icon pack](files/icon-pack.md): the file with the icons of an app, and the list it is made from

[The Trash on the disk](files/trash-format.md): what is in `~/.trash`, and what a good record is

## Networking

- [`net`, `ifconfig`, `ping`, `host`, `nc` and `fetch`](networking/network-commands.md)
- [`/sys/share/certs/trusted.pem`, `/etc/certs/trusted` and `/etc/certs/blocked`](networking/network-commands.md#fetch),
  the files that decide whom programs trust for `https`
- [`/etc/net.conf`](networking/net-conf.md)
- [`/etc/hosts`](networking/hosts-file.md)
- [The `/svc/net` protocol](networking/net-service-protocol.md)
- [The `/svc/dns` protocol](networking/dns-service-protocol.md)

## Window descriptions

- [Limits](kami/description-limits.md): texts, numbers, roles, and what may be said of a hidden element
- [The text form](kami/description-text.md), line by line

## Language models

- [`ask`](assistant/ask-command.md)
- [`/etc/models.toml`](assistant/models-file.md)
- [The `/svc/llm` protocol](assistant/model-service-protocol.md)

[All Sumi documentation](../README.md)
