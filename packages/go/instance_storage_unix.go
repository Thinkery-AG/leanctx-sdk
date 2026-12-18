// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0

//go:build !windows

package leanctx

import (
	"os"
	"syscall"
)

// ownedByCurrentUser reports whether the entry belongs to this process's user.
func ownedByCurrentUser(info os.FileInfo) bool {
	stat, ok := info.Sys().(*syscall.Stat_t)
	return ok && int(stat.Uid) == os.Getuid()
}
