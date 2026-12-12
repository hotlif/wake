import { bind, createContext, useContext, useContextReader } from '@crab-dev/aot-dom'

const Label = createContext('label')
const read: () => string = useContextReader(Label)
const snapshot: string = useContext(Label)
const provider = <Label.Provider value={bind(read)}>{snapshot}</Label.Provider>
// @ts-expect-error the internal lowered call is not an authoring overload
useContext(Label, true)
// @ts-expect-error the provider's value must match the context
const invalid = <Label.Provider value={bind(() => 5)} />
