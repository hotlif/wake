//! Move-only edge payload. The storage is never exposed, pinned or shared.
//! A single monomorphized descriptor establishes both layout and destruction.
use std::{
    any::TypeId,
    cell::Cell,
    marker::PhantomData,
    mem::{ManuallyDrop, MaybeUninit, align_of, size_of},
    ptr,
};

type Storage = MaybeUninit<[usize; 3]>;
struct Descriptor {
    ty: TypeId,
    destroy: unsafe fn(&mut Storage),
}
pub(crate) struct Value {
    storage: Storage,
    descriptor: &'static Descriptor,
    // Construction requires Send, not Sync. Do not infer Sync from raw bytes.
    exclusive: PhantomData<Cell<()>>,
}
const fn inline<T>() -> bool {
    size_of::<T>() <= size_of::<Storage>() && align_of::<T>() <= align_of::<Storage>()
}
unsafe fn destroy<T>(storage: &mut Storage) {
    // SAFETY: only the descriptor paired with new::<T> calls this, once.
    unsafe {
        if inline::<T>() {
            ptr::drop_in_place(storage.as_mut_ptr().cast::<T>())
        } else {
            ptr::drop_in_place(storage.as_mut_ptr().cast::<Box<T>>())
        }
    }
}
trait Layout: 'static {
    const DESCRIPTOR: Descriptor;
}
impl<T: 'static> Layout for T {
    const DESCRIPTOR: Descriptor = Descriptor {
        ty: TypeId::of::<T>(),
        destroy: destroy::<T>,
    };
}
impl Value {
    #[inline]
    pub(crate) fn new<T: Send + 'static>(v: T) -> Self {
        let mut storage = Storage::uninit();
        // SAFETY: Storage fits and aligns T by the inline check, or one
        // sized Box pointer. MaybeUninit preserves padding during moves.
        unsafe {
            if inline::<T>() {
                storage.as_mut_ptr().cast::<T>().write(v)
            } else {
                storage.as_mut_ptr().cast::<Box<T>>().write(Box::new(v))
            }
        }
        Self {
            storage,
            descriptor: &T::DESCRIPTOR,
            exclusive: PhantomData,
        }
    }
    #[inline]
    pub(crate) fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        if self.descriptor.ty != TypeId::of::<T>() {
            return None;
        }
        // SAFETY: exact type identity selects the same representation as
        // new. The reference cannot outlive this immutable borrow.
        Some(unsafe {
            if inline::<T>() {
                &*self.storage.as_ptr().cast::<T>()
            } else {
                (&*self.storage.as_ptr().cast::<Box<T>>()).as_ref()
            }
        })
    }
    #[inline]
    pub(crate) fn into_inner<T: 'static>(self) -> T {
        assert_eq!(self.descriptor.ty, TypeId::of::<T>(), "typed plan edge");
        let this = ManuallyDrop::new(self);
        // SAFETY: type checked before disarming Drop. The sole owner is
        // consumed and the initialized payload is read exactly once.
        unsafe {
            if inline::<T>() {
                this.storage.as_ptr().cast::<T>().read()
            } else {
                *this.storage.as_ptr().cast::<Box<T>>().read()
            }
        }
    }
}
impl Drop for Value {
    fn drop(&mut self) {
        // SAFETY: fields are private, constructed together and never replaced.
        unsafe { (self.descriptor.destroy)(&mut self.storage) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn moves_and_drops_both_layouts_once() {
        #[repr(align(64))]
        struct Aligned(Arc<u64>);
        let a = Arc::new(7);
        assert!(inline::<(u64, u64)>());
        assert!(!inline::<Aligned>());
        let mut values = vec![
            Value::new(a.clone()),
            Value::new(Aligned(a.clone())),
            Value::new([9u8; 96]),
            Value::new(()),
        ];
        values.pop().unwrap().into_inner::<()>();
        assert_eq!(values.pop().unwrap().into_inner::<[u8; 96]>(), [9; 96]);
        assert!(values[0].downcast_ref::<String>().is_none());
        assert_eq!(*values[1].downcast_ref::<Aligned>().unwrap().0, 7);
        drop(values.pop().unwrap().into_inner::<Aligned>());
        drop(values);
        assert_eq!(Arc::strong_count(&a), 1);
    }
}
