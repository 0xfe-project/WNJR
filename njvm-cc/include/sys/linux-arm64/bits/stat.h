#ifndef _WCC_LINUX_ARM64_BITS_STAT_H
#define _WCC_LINUX_ARM64_BITS_STAT_H

// Linux aarch64 (asm-generic) kernel / glibc / musl ABI layout: sizeof(struct stat) == 128, align == 8.
struct stat {
  dev_t st_dev;
  ino_t st_ino;
  mode_t st_mode;
  nlink_t st_nlink;
  uid_t st_uid;
  gid_t st_gid;
  dev_t st_rdev;
  unsigned long __pad1;
  off_t st_size;
  blksize_t st_blksize;
  int __pad2;
  blkcnt_t st_blocks;
  struct timespec st_atim;
  struct timespec st_mtim;
  struct timespec st_ctim;
  unsigned int __unused[2];
};

#endif
