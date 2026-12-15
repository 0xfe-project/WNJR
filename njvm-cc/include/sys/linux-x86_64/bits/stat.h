#ifndef _WCC_LINUX_X86_64_BITS_STAT_H
#define _WCC_LINUX_X86_64_BITS_STAT_H

// Linux x86_64 kernel / glibc / musl ABI layout: sizeof(struct stat) == 144, align == 8.
struct stat {
  dev_t st_dev;
  ino_t st_ino;
  nlink_t st_nlink;
  mode_t st_mode;
  uid_t st_uid;
  gid_t st_gid;
  int __pad0;
  dev_t st_rdev;
  off_t st_size;
  blksize_t st_blksize;
  blkcnt_t st_blocks;
  struct timespec st_atim;
  struct timespec st_mtim;
  struct timespec st_ctim;
  long __unused[3];
};

#endif
