// Position-independent EL0 fixtures. Each range is copied into its own page.
// No calls to kernel text, literal pools or references outside the copied range.
.pushsection .rodata.sumi_user_tests,"a"
.balign 4
.macro begin name
sumi_user_\name:
.endm
.macro finish name
    mov x8, #{exit}
    svc #0
    brk #0
sumi_user_\name\()_end:
.endm
.macro address reg, val
    movz \reg, #((\val) & 65535)
    movk \reg, #((\val) >> 16), lsl #16
.endm
.macro call_sumi nr
    address x8,\nr
    svc #0
.endm
.macro log_flag len
    mov x0,#1
    address x1,{flag}
    mov x2,#\len
    call_sumi {write}
.endm

begin spin
    address x1,{flag}
1:  ldarb w2,[x1]
    cbz w2,1b
    mov x0,#7
finish spin

begin abi
    .irp n,1,2,3,4,5,6,7,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    mov x\n,#(16+\n)
    .endr
    call_sumi {yield_}
    cbnz x0,8f
    .irp n,1,2,3,4,5,6,7,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    cmp x\n,#(16+\n)
    b.ne 8f
    .endr
    call_sumi 999
    cmn x0,#1
    b.ne 8f
    mov x0,#1
    mov x1,#0xffff800000000000
    mov x2,#8
    call_sumi {write}
    cmn x0,#2
    b.ne 8f
    log_flag 4097
    cmn x0,#3
    b.ne 8f
    log_flag 6
    cmp x0,#6
    cset x0,ne
    b 9f
8:  mov x0,#2
9:
finish abi

begin write
    address x1,{flag}
    ldr x2,[x1],#8
    mov x0,#1
    call_sumi {write}
finish write

begin rflags
    mov x9,#0xa0000000
    msr nzcv,x9
    call_sumi {yield_}
    mrs x0,nzcv
    eor x0,x0,x9
finish rflags

begin exit_neg
    mov x0,#-142
finish exit_neg
begin ud2
    udf #0
finish ud2
begin hlt
    mrs x0,sctlr_el1
finish hlt
// AArch64 integer divide by zero is defined. Exercise an alignment fault instead.
begin div0
    adr x0,.+1
    br x0
finish div0
begin int3
    brk #0
finish int3
begin irq
    call_sumi {irq}
finish irq

begin long_write
    address x19,{stack}
    address x20,{flag}
    mov x21,#0
    mov x9,#4096
    mov w10,#1
1:  sub x9,x9,#1
    strb w10,[x19,x9]
    cbnz x9,1b
2:  mov x0,#1
    mov x1,x19
    mov x2,#4096
    call_sumi {write}
    cmp x0,#4096
    b.ne 8f
    add x21,x21,#1
    cmp x21,#{max_writes}
    b.hs 3f
    ldarb w9,[x20]
    cbz w9,2b
3:  mov x0,x21
    b 9f
8:  mov x0,#-1
9:
finish long_write
begin chan_send
    mov x0,#2
    mov x1,xzr
    mov x2,xzr
    mov x3,xzr
    mov x4,xzr
    call_sumi {chan_write}
finish chan_send

.macro map_at handle, offset, rights
    mov x0,\handle
    address x1,({vmo_addr}+\offset)
    mov x2,#\rights
    call_sumi {vmo_map}
    cmp x0,x1
.endm

begin vmo_unmap_touch
    mov x0,#4096
    call_sumi {vmo_create}
    tbnz x0,#63,8f
    map_at x0,0,{map_write}
    b.ne 8f
    mov x19,x0
    mov w9,#1
    strb w9,[x19]
    log_flag 6
    mov x0,x19
    call_sumi {vmo_unmap}
    cbnz x0,8f
    mov w9,#2
    strb w9,[x19]
8:  mov x0,#4
finish vmo_unmap_touch

begin vmo_map_exit
    mov x0,#16384
    call_sumi {vmo_create}
    mov x19,x0
    map_at x19,0,{map_write}
    b.ne 8f
    mov x20,x0
    map_at x19,16384,0
    b.ne 8f
    mov w9,#1
    strb w9,[x20]
    mov w9,#2
    sturb w9,[x0,#-1]
    mov x10,#16383
    ldrb w9,[x0,x10]
    cmp w9,#2
    cset x0,ne
    b 9f
8:  mov x0,#3
9:
finish vmo_map_exit

begin vmo_counter
    map_at #2,0,{map_write}
    b.ne 8f
    address x1,{flag}
1:  ldr x9,[x0]
    add x9,x9,#1
    stlr x9,[x0]
    ldarb w9,[x1]
    cbz w9,1b
    mov x0,#0
    b 9f
8:  mov x0,#1
9:
finish vmo_counter

begin vmo_watcher
    map_at #2,0,0
    b.ne 8f
    mov x19,x0
    map_at #2,0x100000,{map_write}
    mov x9,#{access_denied}
    cmp x0,x9
    b.ne 8f
    ldar x20,[x19]
    address x21,{watch_max}
1:  call_sumi {yield_}
    ldar x9,[x19]
    cmp x9,x20
    b.hi 2f
    subs x21,x21,#1
    b.ne 1b
    b 8f
2:  log_flag 13
    str xzr,[x19]
8:  mov x0,#3
finish vmo_watcher

begin vmo_map_loop
    address x20,{flag}
    ldr x0,[x20]
    call_sumi {vmo_create}
    mov x19,x0
    mov x21,#0
1:  map_at x19,0,{map_write}
    b.ne 8f
    call_sumi {vmo_unmap}
    cbnz x0,8f
    add x21,x21,#1
    cmp x21,#{loop_max}
    b.hs 2f
    ldrb w9,[x20,#8]
    cbz w9,1b
2:  mov x0,x21
    b 9f
8:  mov x0,#-1
9:
finish vmo_map_loop

begin preserve
    address x20,{flag}
    ldr x0,[x20,#16]
    call_sumi {vmo_create}
    mov x19,x0
    mov x21,#0
    address x22,{preserve_max}
1:  ldr x23,[x20]
    .irp n,3,4,5,6,7,9,10,11,12,13,14,15,16,17,18,24,25,26,27,28,29,30
    add x\n,x23,#\n
    .endr
    map_at x19,0,{map_write}
    b.ne 8f
    cmp x2,#{map_write}
    b.ne 7f
    call_sumi {vmo_unmap}
    cbnz x0,8f
    ldr x0,[x20]
    cmp x0,x23
    b.ne 7f
    .irp n,3,4,5,6,7,9,10,11,12,13,14,15,16,17,18,24,25,26,27,28,29,30
    add x0,x23,#\n
    cmp x\n,x0
    b.ne 7f
    .endr
    add x21,x21,#1
    cmp x21,x22
    b.hs 2f
    ldrb w9,[x20,#8]
    cbz w9,1b
2:  mov x0,#0
    b 9f
7:  mov x0,#-2
    b 9f
8:  mov x0,#-1
9:
finish preserve

begin chan_read
    mov x0,#2
    address x1,{stack}
    mov x2,#64
    add x3,x1,#64
    mov x4,#0
    add x5,x1,#128
    call_sumi {chan_read}
finish chan_read
begin read_memory
    address x9,{flag}
    ldp x1,x3,[x9]
    mov x0,#2
    address x2,{stack}
    call_sumi {read_memory}
finish read_memory
begin job_kill
    mov x0,#2
    call_sumi {job_kill}
finish job_kill
begin job_suspend
    mov x0,#2
    call_sumi {job_suspend}
finish job_suspend
begin park
1:  address x0,{flag}
    mov x1,#0
    mov x2,#-1
    call_sumi {futex_wait}
    b 1b
finish park
begin wait_then_spin
    address x0,{flag}
    mov x1,#0
    ldr x2,[x0,#8]
    call_sumi {futex_wait}
1:  b 1b
finish wait_then_spin
.purgem begin
.purgem finish
.purgem address
.purgem call_sumi
.purgem log_flag
.purgem map_at
.popsection
