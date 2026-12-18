// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0

//go:build windows

package leanctx

import "os"

// ownedByCurrentUser is not consulted on Windows, where ownership and the
// private mode are governed by ACLs the SDK does not change.
func ownedByCurrentUser(os.FileInfo) bool { return true }
