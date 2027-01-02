//! Все блоки образуют один поток zlib, который читают и прежние версии Etch.
use flate2::{
    Compression,
    write::{DeflateEncoder, ZlibEncoder},
};
use std::{
    io::{self, Write},
    thread,
};

const BLOCK: usize = 2 * 1024 * 1024;
const WORKERS: usize = 4;
/// RFC 1950, DEFLATE с окном 32 768 байт, обычное сжатие без словаря.
const HEADER: [u8; 2] = [0x78, 0x9c];

pub(super) fn compress(json: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    if json.len() >= WORKERS * BLOCK
        && thread::available_parallelism().is_ok_and(|n| n.get() >= WORKERS)
    {
        return parallel(json, BLOCK);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(json)?;
    Ok(vec![encoder.finish()?])
}

fn parallel(json: &[u8], size: usize) -> io::Result<Vec<Vec<u8>>> {
    let count = json.len().div_ceil(size);
    thread::scope(|scope| {
        let mut tasks = Vec::with_capacity(WORKERS);
        // Распределяем соседние блоки между потоками. Большие изображения обычно идут подряд.
        for start in 0..WORKERS {
            tasks.push(thread::Builder::new().spawn_scoped(scope, move || {
                json.chunks(size)
                    .enumerate()
                    .skip(start)
                    .step_by(WORKERS)
                    .map(|(index, data)| {
                        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                        encoder.write_all(data)?;
                        // Только последний блок закрывает поток DEFLATE.
                        let bytes = if index + 1 == count {
                            encoder.finish()?
                        } else {
                            encoder.flush_finish()?
                        };
                        Ok((index, bytes))
                    })
                    .collect::<io::Result<Vec<_>>>()
            })?);
        }
        let checksum = adler2::adler32_slice(json);
        let mut parts = vec![Vec::new(); count + 1];
        parts[0] = HEADER.to_vec();
        for task in tasks {
            for (index, data) in task
                .join()
                .map_err(|_| io::Error::other("Ошибка потока сжатия снимка"))??
            {
                parts[index + 1] = data;
            }
        }
        parts.push(checksum.to_be_bytes().to_vec());
        Ok(parts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read as _;

    #[test]
    fn one_zlib_stream_preserves_order_at_an_exact_boundary_and_with_a_partial_tail() {
        const STEP: usize = 1024;
        let mut data = Vec::new();
        for n in 0u8..13 {
            data.extend(std::iter::repeat_n(n, STEP));
        }
        for last in [0, 1, STEP - 1, STEP + 1] {
            let input = &data[..data.len() - last];
            let encoded = parallel(input, STEP).expect("compressed").concat();
            let mut reader = ZlibDecoder::new(encoded.as_slice());
            let mut decoded = Vec::new();
            reader.read_to_end(&mut decoded).expect("single zlib frame");
            assert_eq!(decoded, input);
            assert_eq!(reader.total_in(), encoded.len() as u64);
            let mut damaged = encoded;
            *damaged.last_mut().expect("checksum") ^= 1;
            assert!(
                ZlibDecoder::new(damaged.as_slice())
                    .read_to_end(&mut Vec::new())
                    .is_err()
            );
        }
    }
}
