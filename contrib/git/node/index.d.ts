export interface GitOptions {
  /**
   * For commits when neither the configuration nor the environment of the script
   * has a name. Without it, a script sets `user.name` and `user.email`.
   */
  author?: { name: string; email: string };
  /** Largest file that is read into memory or stored. Default 16 MiB. */
  maxObjectBytes?: number;
  /**
   * Memory for objects that a command may need again. Default 6 MiB. The shell's
   * memory limit counts it.
   */
  cacheBytes?: number;
}

/** A command for `new Bash({ commands: [...] })`. */
export interface AddOnCommand {
  readonly name: string;
  /** Native handle. */
  readonly external: unknown;
}

/** The `git` command, for `new Bash({ commands: [git()] })`. */
export declare function git(options?: GitOptions): AddOnCommand;
