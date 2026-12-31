/** A command for `new Bash({ commands: [...] })`. */
export interface AddOnCommand {
  readonly name: string;
  /** Native handle. */
  readonly external: unknown;
}

/** The `fetchkit` command, for `new Bash({ commands: [fetchkit()] })`. */
export declare function fetchkit(): AddOnCommand;
