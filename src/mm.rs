use core::{arch::asm, ptr::write_bytes};

use crate::{
    shell::{print_number, puts},
    trap::{irq_restore, irq_save},
};

pub const PAGE_SIZE: usize = 4096;
pub const RAM_END: usize = 0x88000000; // QEMU -m 128M: 0x8000_0000 + 128 MiB
unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __data_end: u8;
    static __bss_start: u8;
    static __kernel_end: u8;
}

pub const PTE_V: usize = 1 << 0; // Valid: 表项有效
pub const PTE_R: usize = 1 << 1; // Read: 可读
pub const PTE_W: usize = 1 << 2; // Write: 可写
pub const PTE_X: usize = 1 << 3; // Execute: 可执行
pub const PTE_A: usize = 1 << 6; // Accessed: 已访问
pub const PTE_D: usize = 1 << 7; // Dirty: 已修改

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

pub struct PageTable {
    pub root_pa: usize,
}

impl PageTable {
    pub fn new() -> Self {
        Self {
            root_pa: alloc_frame().expect("oom: root page table"),
        }
    }

    pub fn map_page(&mut self, va: usize, pa: usize, flags: usize) {
        assert!(va % PAGE_SIZE == 0 && pa % PAGE_SIZE == 0);
        let mut table_pa = self.root_pa;

        for level in (1..=2).rev() {
            let idx = (va >> (level * 9 + 12)) & 0x1ff;
            let pte_ptr = unsafe {
                (table_pa as *mut usize).add(idx)
            };
            let pte = unsafe { *pte_ptr };

            table_pa = if pte & PTE_V != 0 {
                (pte >> 10) << 12
            } else {
                let next_pa = alloc_frame().expect("oom: page table");
                unsafe {
                    *pte_ptr = (next_pa >> 12) << 10 | PTE_V;
                }
                next_pa
            };
        }

        let idx = (va >> 12) & 0x1ff;
        let pte_ptr = unsafe { (table_pa as *mut usize).add(idx) };
        unsafe {
            *pte_ptr = (pa >> 12) << 10 | flags | PTE_V | PTE_A | PTE_D;
        }
    }

    pub fn map_range(&mut self, start: usize, end: usize, flags: usize) {
        let mut addr = start;
        while addr < end {
            self.map_page(addr, addr, flags);
            addr += PAGE_SIZE;
        }
    }

    pub fn translate(&self, va: usize) -> Option<(usize, usize)> {
        let mut table_pa = self.root_pa;

        for level in (0..=2).rev() {
            let idx = (va >> (level * 9 + 12)) & 0x1ff;
            let pte = unsafe {
                *((table_pa as *const usize).add(idx))
            };
            if pte & PTE_V == 0 {
                return None;
            }
            let pa_base = (pte >> 10) << 12;
            if level == 0 {
                let offset = va & (PAGE_SIZE - 1);
                let flags = pte & 0x3ff;
                return Some((pa_base | offset, flags));
            }
            table_pa = pa_base;
        }
        None
    }
}

fn build_kernel_pt() -> PageTable {
    let mut pt = PageTable::new();

    let text_start = &raw const __text_start as usize;
    let text_end = &raw const __text_end as usize;
    let rodata_start = &raw const __rodata_start as usize;
    let rodata_end = &raw const __rodata_end as usize;
    let data_start = &raw const __data_start as usize;
    let data_end = &raw const __data_end as usize;
    let bss_start = &raw const __bss_start as usize;
    let kernel_end = &raw const __kernel_end as usize;

    pt.map_range(text_start, text_end, PTE_R | PTE_X);      // 代码: 只读 + 可执行
    pt.map_range(rodata_start, rodata_end, PTE_R);          // 常量: 纯只读
    pt.map_range(data_start, data_end, PTE_R | PTE_W);      // 数据: 可读写
    pt.map_range(bss_start, kernel_end, PTE_R | PTE_W);     // BSS: 可读写
    pt.map_range(kernel_end, RAM_END, PTE_R | PTE_W); // 剩余内存: 可读写

    pt.map_range(0x1000_0000, 0x1000_9000, PTE_R | PTE_W);
    pt.map_range(0x0c00_0000, 0x0c20_2000, PTE_R | PTE_W);

    pt
}

fn enable_paging(root_pa: usize) {
    let satp = (8usize << 60) | (root_pa >> 12);
    unsafe {
        asm!(
            "csrw satp, {}",
            "sfence.vma",
            in(reg) satp,
    );
    }
}


pub fn mm_init() {
    let kernel_end = (&raw const __kernel_end) as usize;
    unsafe {
        (*(&raw mut ALLOCATOR)).init(kernel_end, RAM_END);
    }    
    puts("mm: ");
    print_number(free_frames() as u32);
    puts(" frames free\n");

    let pt = build_kernel_pt();
    let leaf = PTE_V | PTE_A | PTE_D;
    let text = (&raw const __text_start) as usize;
    let rodata = (&raw const __rodata_start) as usize;
    assert_eq!(pt.translate(text), Some((text, PTE_R | PTE_X | leaf)));
    assert_eq!(pt.translate(rodata), Some((rodata, PTE_R | leaf)));

    enable_paging(pt.root_pa);
    puts("mm: Sv39 paging enabled\n");
}
