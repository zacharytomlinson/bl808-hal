use bl808_hal::{
    dma::{Address, AddressError, WRAM},
    security::{CcmpKey, CcmpRx},
};

#[test]
fn dma_rejects_aliases_outside_the_board_reservation() {
    let reserve = 0x22030000..0x22038000;
    assert_eq!(
        Address::checked(0x22030000, 0x2640, 64, reserve.clone())
            .unwrap()
            .bits(),
        0x22030000
    );
    assert_eq!(
        Address::from_cached(0x62030000, 0x2640, 64, reserve.clone())
            .unwrap()
            .bits(),
        0x22030000
    );
    for (ptr, len, align, error) in [
        (0x22030000, 0, 64, AddressError::Range),
        (0x22030004, 64, 64, AddressError::Alignment),
        (0x62030000, 16, 64, AddressError::Range),
        (0x22037fc0, 65, 64, AddressError::Range),
        (0x22030000, usize::MAX, 64, AddressError::Range),
    ] {
        assert_eq!(
            Address::checked(ptr, len, align, reserve.clone()),
            Err(error)
        );
    }
    assert!(Address::checked(WRAM.end - 4, 8, 4, WRAM).is_err());
}

#[test]
fn ccmp_uses_key_valid_and_cipher_status() {
    let clear = CcmpRx::from_status(0x08047801);
    let ccmp = CcmpRx::from_status(0x0a04781d);
    assert!(!clear.verified() && clear.key_index.is_none());
    assert!(ccmp.verified() && ccmp.key_index == Some(8));
    assert!(!CcmpRx::from_status(0x0a047805).verified());
    assert!(CcmpKey::checked(0).is_none());
    assert_eq!(CcmpKey::checked(8).unwrap().slot(), 8);
}
