//! Allocated interrupt resources of a device (read-only Configuration Manager queries).

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    ALLOC_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle, CM_Get_First_Log_Conf, CM_Get_Next_Res_Des,
    CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Size, CR_NO_MORE_LOG_CONF, CR_NO_MORE_RES_DES, CR_SUCCESS, IRQ_DES_64,
    ResType_IRQ,
};

/// Interrupt numbers allocated to the device, signed (message-signaled ones come back negative).
/// `Some(vec![])` = no allocated configuration; `None` = the query failed.
pub fn allocated_irqs(dev_inst: u32) -> Option<Vec<i64>> {
    let mut log_conf = 0usize;
    // SAFETY: `log_conf` is a live out-parameter.
    let cr = unsafe { CM_Get_First_Log_Conf(Some(&mut log_conf), dev_inst, ALLOC_LOG_CONF) };
    if cr == CR_NO_MORE_LOG_CONF {
        return Some(Vec::new());
    }
    if cr != CR_SUCCESS {
        return None;
    }
    let result = walk_irqs(log_conf);
    // SAFETY: `log_conf` was returned by CM_Get_First_Log_Conf and is freed once.
    unsafe {
        let _ = CM_Free_Log_Conf_Handle(log_conf);
    }
    result
}

fn walk_irqs(log_conf: usize) -> Option<Vec<i64>> {
    let mut irqs = Vec::new();
    // The first call walks from the log conf; later ones from the previous resource descriptor.
    let mut current = log_conf;
    let mut owned = false;
    let mut ok = true;
    loop {
        let mut next = 0usize;
        // SAFETY: `next` is a live out-parameter; `current` is a valid handle.
        let cr = unsafe { CM_Get_Next_Res_Des(&mut next, current, ResType_IRQ, None, 0) };
        if owned {
            // SAFETY: `current` is a res-des handle we obtained and have not freed yet.
            unsafe {
                let _ = CM_Free_Res_Des_Handle(current);
            }
        }
        if cr != CR_SUCCESS {
            // CR_NO_MORE_RES_DES ends the walk normally; anything else is a failed query.
            ok = ok && cr == CR_NO_MORE_RES_DES;
            break;
        }
        current = next;
        owned = true;
        match read_irq(current) {
            Some(n) => irqs.push(n),
            None => ok = false,
        }
    }
    ok.then_some(irqs)
}

fn read_irq(res_des: usize) -> Option<i64> {
    let mut size = 0u32;
    // SAFETY: `size` is a live out-parameter.
    if unsafe { CM_Get_Res_Des_Data_Size(&mut size, res_des, 0) } != CR_SUCCESS {
        return None;
    }
    let len = (size as usize).clamp(size_of::<IRQ_DES_64>(), 4096);
    let mut buf = vec![0u8; len];
    // SAFETY: `buf` is `len` bytes (>= size) and outlives the call.
    if unsafe { CM_Get_Res_Des_Data(res_des, buf.as_mut_ptr().cast(), len as u32, 0) } != CR_SUCCESS {
        return None;
    }
    // SAFETY: `buf` holds at least size_of::<IRQ_DES_64>() bytes; the struct is read unaligned.
    let header: IRQ_DES_64 = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    let alloc = header.IRQD_Alloc_Num;
    Some(i64::from(alloc as i32))
}
