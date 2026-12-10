/* Ctrl+C for a C program on Sumi (phase 7.5b spec §5.4). POSIX signals are not there yet:
 * `signal(SIGINT, f)` is accepted and `f` is never called. A program that wants Ctrl+C instead
 * of being ended by it asks for this descriptor and reads it: each Ctrl+C reads as one byte,
 * 0x03, and a read waits for the next (it reads 0, the end, once the starter is gone).
 *
 * It is given once: a second call returns -1 with errno EBUSY. Closing it hands Ctrl+C back to
 * the program's starter, which ends the program on Ctrl+C again. -1 with errno ENOENT if the
 * program was started without its control channel. */
#ifndef SUMI_INTERRUPT_H
#define SUMI_INTERRUPT_H

#ifdef __cplusplus
extern "C" {
#endif

int sumi_interrupt_fd(void);

#ifdef __cplusplus
}
#endif

#endif
