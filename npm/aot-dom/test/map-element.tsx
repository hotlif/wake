import { mapElement, type Mountable } from '@crab-dev/aot-dom'

const editor: Mountable = mapElement(<input />, (type, props) => ({
  title: typeof type === 'string' ? type : props.title,
}))
// @ts-expect-error A dynamic reader is not a JSX element
mapElement(() => editor, () => ({}))
// @ts-expect-error Only the source element can determine the key
mapElement(editor, () => ({ key: 'replacement' }))
