// Command simdbench times the Go standard and x/crypto implementations the Sond SIMD kernels
// are compared with, over the same 16 KiB buffer and repetition count as benches/simd/*.snd.
//
// Output: one line per primitive, `<primitive> go <MB/s>`.
package main

import (
	"crypto/sha256"
	"fmt"
	"time"

	"golang.org/x/crypto/chacha20"
	"golang.org/x/crypto/chacha20poly1305"
)

const (
	size = 16384
	reps = 400
)

func report(name string, d time.Duration) {
	fmt.Printf("%s go %d\n", name, int64(size*reps)*1000/d.Nanoseconds())
}

func main() {
	key := make([]byte, 32)
	nonce := make([]byte, 12)
	src := make([]byte, size)
	dst := make([]byte, size+16)
	for i := range src {
		src[i] = byte(i * 7)
	}

	t := time.Now()
	for k := 0; k < reps; k++ {
		c, err := chacha20.NewUnauthenticatedCipher(key, nonce)
		if err != nil {
			panic(err)
		}
		c.SetCounter(uint32(k))
		c.XORKeyStream(dst[:size], src)
	}
	report("chacha20", time.Since(t))

	aead, err := chacha20poly1305.New(key)
	if err != nil {
		panic(err)
	}
	t = time.Now()
	for k := 0; k < reps; k++ {
		aead.Seal(dst[:0], nonce, src, nil)
	}
	report("chacha20poly1305", time.Since(t))

	var sink [32]byte
	t = time.Now()
	for k := 0; k < reps; k++ {
		sink = sha256.Sum256(src)
	}
	report("sha256", time.Since(t))
	_ = sink
}
