/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use dom_struct::dom_struct;
use html5ever::{LocalName, Prefix};
use js::rust::HandleObject;

use crate::dom::bindings::codegen::Bindings::HTMLDivElementBinding::HTMLDivElementMethods;
#[cfg(all(feature = "js-quickjs", target_os = "linux", target_arch = "x86_64"))]
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::DomRoot;
use crate::dom::bindings::str::DOMString;
use crate::dom::document::Document;
use crate::dom::html::htmlelement::HTMLElement;
use crate::dom::node::Node;

#[dom_struct]
pub(crate) struct HTMLDivElement {
    htmlelement: HTMLElement,
}

impl HTMLDivElement {
    fn new_inherited(
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
    ) -> HTMLDivElement {
        HTMLDivElement {
            htmlelement: HTMLElement::new_inherited(local_name, prefix, document),
        }
    }

    pub(crate) fn new(
        cx: &mut js::context::JSContext,
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
        proto: Option<HandleObject>,
        _parsed: bool,
    ) -> DomRoot<HTMLDivElement> {
        let value = HTMLDivElement::new_inherited(local_name, prefix, document);
        #[cfg(all(feature = "js-quickjs", target_os = "linux", target_arch = "x86_64"))]
        let parent = script_bindings::lifeline::context(_parsed);
        #[cfg(all(feature = "js-quickjs", target_os = "linux", target_arch = "x86_64"))]
        let value = if proto.is_none() && script_bindings::lifeline::enabled() {
            match script_bindings::lifeline::try_div(
                value,
                document,
                parent,
                _parsed as usize,
                script_bindings::lifeline::runtime(cx),
            ) {
                Ok(slot) => {
                    // SAFETY: only this concrete eager wrapper can publish the slot.
                    #[expect(unsafe_code)]
                    return unsafe {
                        crate::dom::bindings::codegen::GenericBindings::HTMLDivElementBinding::HTMLDivElement_Binding::WrapSlot::<crate::DomTypeHolder>(
                            cx, document.window().upcast(), None, slot,
                        )
                    };
                },
                Err(value) => value,
            }
        } else {
            value
        };
        let node = Box::new(value);
        #[cfg(all(feature = "js-quickjs", target_os = "linux", target_arch = "x86_64"))]
        script_bindings::lifeline::allocated(&*node, document, parent, _parsed as usize, "D");
        Node::reflect_node_with_proto(cx, node, document, proto)
    }
}

impl HTMLDivElementMethods<crate::DomTypeHolder> for HTMLDivElement {
    // https://html.spec.whatwg.org/multipage/#dom-div-align
    make_getter!(Align, "align");

    // https://html.spec.whatwg.org/multipage/#dom-div-align
    make_setter!(SetAlign, "align");
}
