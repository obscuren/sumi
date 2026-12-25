//! Repeat admission evidence on every boot, including remounts.
use crate::{
    desktop_memory::Memory,
    qemu::{Step, Step::*},
};

pub(super) fn boot_checks<'a>(memory: Memory, gpu: bool) -> Vec<Step<'a>> {
    let mut steps = vec![ExpectAtLeast {
        tag: "job",
        text: "kernel heap,",
        min: memory.minimum_frames(),
        warn: None,
    }];
    if memory == Memory::EightGiB {
        steps.extend([
            Seen {
                tag: "pmm",
                text: "high frame above 4 GiB verified",
            },
            Await {
                tag: "virtio-blk",
                text: "queue and headers above 4 GiB",
            },
        ]);
    }

    if gpu {
        for text in [
            "GPU import unsupported",
            "GPU present failed",
            "using boot display",
        ] {
            steps.insert(0, Forbid { tag: "dispd", text });
        }
        steps.extend([
            Seen {
                tag: "dispd",
                text: "virtio GPU bound",
            },
            Seen {
                tag: "dispd",
                text: "GPU imported generation=",
            },
        ]);
    }
    steps
}

#[test]
fn each_boot_requires_selected_memory_and_display_path() {
    use crate::qemu::replay;
    let high = boot_checks(Memory::EightGiB, true);
    let lines = [
        " 0.1 pmm high frame above 4 GiB verified",
        " 0.2 job root job: 120 MiB kernel heap, 2042894 frames",
        " 0.3 virtio-blk queue and headers above 4 GiB",
        " 0.4 dispd virtio GPU bound",
        " 0.5 dispd GPU imported generation=1",
    ];
    assert_eq!(replay(&high, &[], &lines), Ok(true));
    for missing in 0..lines.len() {
        let mut incomplete = lines.to_vec();
        incomplete.remove(missing);
        assert_ne!(replay(&high, &[], &incomplete), Ok(true));
    }
    let mut fallback = lines.to_vec();
    fallback.insert(3, " 0.35 dispd using boot display");
    assert!(replay(&high, &[], &fallback).is_err());
    let low = [" 0.1 job root job: 56 MiB kernel heap, 235466 frames"];
    assert_eq!(
        replay(&boot_checks(Memory::Low, false), &[], &low),
        Ok(true)
    );
    // Half of the machine is not enough.
    let half = [" 0.1 job root job: 56 MiB kernel heap, 107123 frames"];
    assert_ne!(
        replay(&boot_checks(Memory::Low, false), &[], &half),
        Ok(true)
    );
    assert_ne!(replay(&high, &[], &low), Ok(true));
}
