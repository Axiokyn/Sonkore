//! The CRC-32 of ZIP, PNG and Ethernet, which TTA and Monkey's Audio check
//! their frames with.

const TABLES: [[u32; 256]; 8] = {
    let mut tables = [[0; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = value >> 1 ^ if value & 1 != 0 { 0xEDB8_8320 } else { 0 };
            bit += 1;
        }
        tables[0][i] = value;
        i += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut i = 0;
        while i < 256 {
            let before = tables[table - 1][i];
            tables[table][i] = before >> 8 ^ tables[0][(before & 0xFF) as usize];
            i += 1;
        }
        table += 1;
    }
    tables
};

pub struct Crc32(u32);

impl Crc32 {
    pub fn new() -> Self {
        Crc32(u32::MAX)
    }

    pub fn add(&mut self, bytes: &[u8]) {
        let (eights, rest) = bytes.as_chunks::<8>();
        for b in eights {
            let low = self.0 ^ u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            self.0 = TABLES[7][(low & 0xFF) as usize]
                ^ TABLES[6][(low >> 8 & 0xFF) as usize]
                ^ TABLES[5][(low >> 16 & 0xFF) as usize]
                ^ TABLES[4][(low >> 24) as usize]
                ^ TABLES[3][b[4] as usize]
                ^ TABLES[2][b[5] as usize]
                ^ TABLES[1][b[6] as usize]
                ^ TABLES[0][b[7] as usize];
        }
        for &b in rest {
            self.0 = self.0 >> 8 ^ TABLES[0][((self.0 ^ u32::from(b)) & 0xFF) as usize];
        }
    }

    pub fn value(&self) -> u32 {
        !self.0
    }
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.add(bytes);
    crc.value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_value_whole_and_in_pieces() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let bytes: Vec<u8> = (0..100u32).map(|i| (i * 7) as u8).collect();
        let mut pieces = Crc32::new();
        for piece in bytes.chunks(13) {
            pieces.add(piece);
        }
        assert_eq!(pieces.value(), crc32(&bytes));
    }
}
