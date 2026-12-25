# Sumi Internals

When can the desktop reuse a display buffer? Follow this question through
the existing VirtIO GPU design and its integration evidence.

1. Identify the components on either side of the
   [display interface](../virtio-gpu.md#interface-and-ownership).
2. Trace [who owns each buffer](../virtio-gpu.md#seat-and-buffer-ownership)
   and what [device completion](../virtio-gpu.md#virtio-completion) means.
3. Compare the model with the [observations from desktop integration](../graphics-validation.md#ownership-and-measurement).
   Which parts did the checks exercise, and on which build?

## Date and time

[How the date gets from the hardware clock to every program](../invariants.md#9-hardware)
(rule X11): `clockd`, the kernel's one number and its three states.

## File recovery

[Trace a saved file through an edit and a power cut](kurafs/file-recovery.md).

## Independent recovery

[How recovery authorizes one read](kurafs/independent-recovery.md).

## Space and storage alerts

[How KuraFS explains a refusal and schedules alerts](kurafs/space-and-alerts.md).

## Networking

1. [Follow a frame through the `virtio-net` driver](networking/virtio-net.md).
2. [Follow a connection through `netd`](networking/netd.md).
3. [See how `dnsd` tells a real DNS reply from a forged one](networking/dnsd.md).
4. [See how a blocked authority stays blocked](../invariants.md#18-network-phase-11)
   (rules NET12 to NET14): what `sumi-tls` reads, when it refuses, and how it looks
   for a blocked key.

## Kami

1. [Follow one letter through a window of 5,000 elements](kami/layout-and-measuring.md).
2. [See which row a click is for](kami/rows-and-clicks.md) while the rows change, what quick clicks
   and keys are for, and how a table of 50,000 rows reads only those on screen.
3. [See how a window describes itself](kami/describing-windows.md), and how a private part stays
   out of it.
4. [Follow a program to its place at the top of the desktop](kami/sheet.md), and see when Kami says that its
   edge stands still.

## Reading windows

[Follow a question for a window through `appd`](desktop/reading-a-window.md), to the app and back, and see
where it stops for a program that may not ask, a lock and a description that makes no sense.

## Files

1. [See how a folder is read while it changes](files/reading-a-folder.md), and why a row that was
   selected never comes to stand for another file.
2. [Follow a move to another disk step by step](files/changing-files.md), and see where the whole
   file is after each.

## Language models

[Follow a question through `llmd`, and a cancel back](assistant/llmd.md).

[All Sumi documentation](../README.md)
