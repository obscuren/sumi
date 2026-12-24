# Sumi Administration Guide

Before changing a storage policy, identify the affected files and check which
usage figures your account can see.

1. Map [settings, personal files and disks](../hierarchy.md) to their locations.
2. [Check space usage](../kura.md#see-what-uses-space). Compare file lengths
   with the space occupied by live data and history.
3. Read the [administration rules](../kura.md#administration) for the scope
   of a change and the authority it requires.
4. Consult [pool health and maintenance](../kura.md#pool-health-and-maintenance)
   before scheduling maintenance.

## Date and time

Sumi reads the machine's hardware clock once, when it starts. Every program then
gets the date from the kernel. The date is only as right as that clock: nothing
corrects it later, and no command sets it, not even with `sudo`. In a virtual
machine the clock is the one the host provides.

**The hardware clock must hold UTC, not local time.** `date` shows local time: it uses
the time zone in `TZ`, which each login sets from `timezone` in `/etc/console.conf`.

1. Run `date`, and `date -u` for UTC.
2. If `date -u` is right and `date` is not, only the time zone is wrong. Leave
   the clock alone. Correct `timezone` with `sudo kibi /etc/console.conf`, and restart
   Sumi. Sumi reads the file once, when it starts. The status row of the consoles
   reads the image's own copy instead, `/boot/etc/console.conf`, also once at the
   start. That copy changes only with a new image.
3. If `date -u` is wrong, see on a console what the start found. A terminal window of the
   desktop cannot read the log:

   ```sh
   bootlog | grep clockd
   ```

| The line says | What it means |
| --- | --- |
| `the date is 2026-12-22 14:03 UTC` | The clock was read and this date was set. If it is wrong, the hardware clock is wrong. |
| `no clock device: the date is not known` | No clock was there within 5 seconds. Such a start takes about 5 seconds longer. |
| `the clock does not answer: the date is not known` | The device is there, but gave no time in three tries. |
| `the clock says a time before 2026: the date is not known` | The clock lost its time, for example because its battery is empty. |
| `cannot set the clock: …` | A fault in Sumi: the kernel refused the date. |

Without a date the system runs, and its clocks count from 1 January 1970. New files
get such dates too, and [automatic versions of homes](../kura.md) can pause. `https`
refuses every site, because certificates are valid between two dates.

To correct the date, set the hardware clock to UTC outside Sumi (in the machine's
firmware or on the host) and restart Sumi. A clock that appears later than those
5 seconds is not looked at again before the next start.

Changing the clock also affects storage:

- **Set back:** until the date passes the latest one recorded, automatic versions of
  homes pause, and disk checks and storage notices carry no date.
- **Set ahead:** automatic versions of homes count as older and can be deleted early.

Host tests cover this. Test boots of 23 December 2026, on x86 and ARM, showed the
right date. None had a missing clock, or a date that changed.
[Rule X11](../invariants.md#9-hardware) has the details.

## File recovery

[Check authority, space and undo before recovering a file](kurafs/file-recovery.md).

## Independent recovery

[Inspect a KuraFS pool from recovery](kurafs/independent-recovery.md).

## Space and storage alerts

[Diagnose space pressure and storage warnings](kurafs/space-and-alerts.md).

## Networking

1. [Set the network's address and DNS servers](networking/network-settings.md).
2. [Check how names are resolved](networking/name-resolution.md).
3. [Decide who may listen for outside connections](networking/listen-grants.md).
4. [Decide whom programs trust for `https`](networking/trusted-authorities.md): add,
   remove and block certificate authorities.

## Language models

[Set up the models that people can ask](assistant/setting-up-models.md): what leaves this
computer, `https` and plain `http`, and the entry for a disk that you already have.

[All Sumi documentation](../README.md)
