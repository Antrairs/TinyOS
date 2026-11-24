use core::ptr::write_bytes;

use crate::{
    shell::{print_number, puts},
    trap::{irq_restore, irq_save},
};

pub const PAGE_SIZE: usize = 4096;
pub const RAM_END: usize = 0x88000000; // QEMU -m 128M: 0x8000_0000 + 128 MiB
unsafe extern "C" {
    static __kernel_end: u8;
}

struct FrameAllocator {
    next_pa: usize,
    end_pa: usize,
    free_head: usize,
    free_count: usize,
}

impl FrameAllocator {
    const fn new() -> Self {
        Self {
            next_pa: 0,
            end_pa: 0,
            free_head: 0,
            free_count: 0,
        }
    }

    fn init(&mut self, start: usize, end: usize) {
        let aligned = (start + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        self.next_pa = aligned;
        self.end_pa = end & !(PAGE_SIZE - 1);
        self.free_head = 0;
        self.free_count = (self.end_pa - self.next_pa) / PAGE_SIZE;
    }

    fn alloc(&mut self) -> Option<usize> {
        let pa = if self.free_head != 0 {
            let head = self.free_head;
            self.free_head = unsafe { *(head as *const usize) };
            head
        } else if self.next_pa + PAGE_SIZE <= self.end_pa {
            let pa = self.next_pa;
            self.next_pa += PAGE_SIZE;
            pa
        } else {
            return None;
        };
        self.free_count -= 1;
        unsafe {
            write_bytes(pa as *mut u8, 0, PAGE_SIZE);
        }
        Some(pa)
    }

    fn free(&mut self, pa: usize) {
        debug_assert!(pa % PAGE_SIZE == 0 && pa < self.end_pa);
        unsafe {
            *(pa as *mut usize) = self.free_head;
        }
        self.free_head = pa;
        self.free_count += 1;
    }
}

static mut ALLOCATOR: FrameAllocator = FrameAllocator::new();

pub fn alloc_frame() -> Option<usize> {
    let saved = irq_save();
    let res = unsafe { (*(&raw mut ALLOCATOR)).alloc() };
    irq_restore(saved);
    res
}

pub fn free_frame(pa: usize) {
    let saved = irq_save();
    unsafe { (*(&raw mut ALLOCATOR)).free(pa) };
    irq_restore(saved);
}

pub fn free_frames() -> usize {
    let saved = irq_save();
    let n = unsafe { (*(&raw const ALLOCATOR)).free_count };
    irq_restore(saved);
    n
}

pub fn init() {
    let kernel_end = (&raw const __kernel_end) as usize;
    unsafe {
        (*(&raw mut ALLOCATOR)).init(kernel_end, RAM_END);
    }

    let before = free_frames();
    let a = alloc_frame().expect("oom");
    let b = alloc_frame().expect("oom");
    assert!(a != b && a % PAGE_SIZE == 0 && b % PAGE_SIZE == 0);
    free_frame(a);
    free_frame(b);
    assert_eq!(free_frames(), before);

    puts("mm: ");
    print_number(before as u32);
    puts(" frames free\n");
}
