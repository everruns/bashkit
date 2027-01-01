/** A command for `new Bash({ commands: [...] })`. */
export interface AddOnCommand {
  readonly name: string;
  /** Native handle. */
  readonly external: unknown;
}

/** The `mk` command, for `new Bash({ commands: [markkit()] })`. */
export declare function markkit(): AddOnCommand;
