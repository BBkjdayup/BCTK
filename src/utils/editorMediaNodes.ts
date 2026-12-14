import { mergeAttributes, Node } from '@tiptap/core'
import Image from '@tiptap/extension-image'

export const EditorImage = Image.extend({
  addAttributes() {
    return {
      ...this.parent?.(),
      src: { default: null },
      resourceId: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-resource-id'),
        renderHTML: (attributes) => attributes.resourceId
          ? { 'data-resource-id': attributes.resourceId }
          : {},
      },
      nodeId: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-node-id'),
        renderHTML: (attributes) => attributes.nodeId
          ? { 'data-node-id': attributes.nodeId }
          : {},
      },
      width: {
        default: null,
        parseHTML: (element) => element.getAttribute('width'),
        renderHTML: (attributes) => attributes.width ? { width: attributes.width } : {},
      },
      height: {
        default: null,
        parseHTML: (element) => element.getAttribute('height'),
        renderHTML: (attributes) => attributes.height ? { height: attributes.height } : {},
      },
    }
  },
  parseHTML() {
    return [{ tag: 'img[src]' }, { tag: 'img[data-resource-id]' }]
  },
  renderHTML({ HTMLAttributes }) {
    const attributes = mergeAttributes(this.options.HTMLAttributes, HTMLAttributes)
    if (!attributes.src) delete attributes.src
    if (!attributes['data-resource-id']) delete attributes['data-resource-id']
    if (!attributes['data-node-id']) delete attributes['data-node-id']
    return ['img', attributes]
  },
}).configure({ allowBase64: true, inline: true })

export const EditorMath = Node.create({
  name: 'mathNode',
  group: 'inline',
  inline: true,
  atom: true,
  selectable: true,
  addAttributes() {
    return {
      latex: {
        default: '',
        parseHTML: (element) => element.getAttribute('data-latex') ?? '',
      },
    }
  },
  parseHTML() {
    return [{ tag: 'span.math-node[data-latex]' }]
  },
  renderHTML({ node }) {
    return ['span', {
      class: 'math-node',
      'data-latex': node.attrs.latex,
      title: node.attrs.latex,
    }, node.attrs.latex]
  },
  renderText({ node }) {
    return String(node.attrs.latex ?? '').trim()
  },
})
