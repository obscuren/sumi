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

## File recovery

[Check authority, space and undo before recovering a file](kurafs/file-recovery.md).

## Networking

Before changing how names resolve, save copies of the files you will edit.

1. Read [how names are resolved](networking/name-resolution.md) and where
   `dnsd` finds each answer, then change `/etc/hosts` or the DNS servers.

[All Sumi documentation](../README.md)
