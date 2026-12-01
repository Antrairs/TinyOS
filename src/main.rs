#![no_std]
#![no_main]

extern crate alloc;

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

mod block;

mod fat12;
use fat12::Fat12;

mod virtio;
use crate::task::start_os;
use crate::virtio::VirtioBlock;

mod shell;
use shell::puts;

mod mm;
mod task;
mod trap;

global_asm!(
    r#"
    .section .text.entry
    .global _start

_start:
    la sp, __stack_top

    call kernel_main

1:
    wfi
    j 1b
"#
);

#[unsafe(no_mangle)]
pub extern "C" fn kernel_main() -> ! {
    trap::init_trap();
    mm::mm_init();
    let base = match virtio::find_block_device() {
        Some(base) => base,
        None => {
            puts("VirtIO block not found!\n");
            halt();
        }
    };

    let mut disk = match VirtioBlock::new(base) {
        Some(disk) => disk,
        None => {
            puts("VirtIO init failed!\n");
            halt();
        }
    };

    let mut fs = Fat12::new(&mut disk);

    start_os(shell::shell_task, &mut fs as *mut Fat12<'_> as usize);
}

fn halt() -> ! {
    loop {
        unsafe {
            asm!("wfi");
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    puts("\nKernel panic!\n");
    halt();
}
