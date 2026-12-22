// Package uuid implements the small RFC 4122 subset needed by provider adapters.
package uuid

import (
	"crypto/rand"
	"crypto/sha1"
	"encoding/hex"
)

// UUID is a 16-byte RFC 4122 identifier.
type UUID [16]byte

// NameSpaceOID is the RFC 4122 DNS/ISO OID namespace used by deterministic IDs.
var NameSpaceOID = UUID{
	0x6b, 0xa7, 0xb8, 0x12, 0x9d, 0xad, 0x11, 0xd1,
	0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
}

// New returns a random version 4 UUID.
func New() UUID {
	var id UUID
	if _, err := rand.Read(id[:]); err != nil {
		panic(err)
	}
	id[6] = id[6]&0x0f | 0x40
	id[8] = id[8]&0x3f | 0x80
	return id
}

// NewString returns a random version 4 UUID in canonical form.
func NewString() string { return New().String() }

// NewSHA1 returns a name-based version 5 UUID.
func NewSHA1(space UUID, data []byte) UUID {
	h := sha1.New()
	h.Write(space[:])
	h.Write(data)
	var id UUID
	copy(id[:], h.Sum(nil))
	id[6] = id[6]&0x0f | 0x50
	id[8] = id[8]&0x3f | 0x80
	return id
}

// String returns the canonical lowercase hyphenated form.
func (u UUID) String() string {
	var buf [36]byte
	hex.Encode(buf[0:8], u[0:4])
	buf[8] = '-'
	hex.Encode(buf[9:13], u[4:6])
	buf[13] = '-'
	hex.Encode(buf[14:18], u[6:8])
	buf[18] = '-'
	hex.Encode(buf[19:23], u[8:10])
	buf[23] = '-'
	hex.Encode(buf[24:36], u[10:16])
	return string(buf[:])
}
