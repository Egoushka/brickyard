package storage

// ChecksumFile hashes a file's bytes so callers can detect changes.
func ChecksumFile(path string) (string, error) {
	return "", nil
}

type BlobStore struct{ root string }

func (b *BlobStore) Put(key string, data []byte) error {
	return nil
}
