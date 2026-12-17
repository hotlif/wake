/** Encoded representations are present only when smaller than the original. */
export interface FederationDeliveryFile {
  readonly mime: string
  readonly identity: Uint8Array
  readonly gzip?: Uint8Array
  readonly br?: Uint8Array
}

/** Read a trusted, completed v1 build. Paths include the leading slash. */
export function prepareFederationDelivery(outputDir: string): Promise<ReadonlyMap<string, FederationDeliveryFile>>

/** Returns undefined when the client rejects all available representations. */
export function selectFederationResponse(file: FederationDeliveryFile, acceptEncoding?: string): {
  readonly body: Uint8Array
  readonly headers: Readonly<Record<string, string>>
} | undefined
