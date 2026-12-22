/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::Cell;
use std::rc::Rc;

use atomic_refcell::AtomicRefCell;
use base64::Engine as _;
use cssparser::Parser;
use dom_struct::dom_struct;
use html5ever::{LocalName, Prefix, local_name, ns};
use js::context::{JSContext, NoGC};
use js::rust::HandleObject;
use layout_api::SVGElementData;
use script_bindings::cell::DomRefCell;
use servo_arc::Arc as ServoArc;
use servo_url::ServoUrl;
use style::attr::{AttrValue, parse_double};
use style::parser::ParserContext;
use style::properties::{ComputedValues, LonghandId, PropertyDeclarationId};
use style::str::char_is_whitespace;
use style::stylesheets::Origin;
use style::values::specified::LengthPercentage;
use style_traits::ParsingMode;
use uuid::Uuid;
use xml5ever::serialize::TraversalScope;

use crate::dom::bindings::codegen::Bindings::DocumentBinding::DocumentMethods;
use crate::dom::bindings::codegen::Bindings::NodeBinding::NodeMethods;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::{DomRoot, LayoutDom};
use crate::dom::bindings::str::DOMString;
use crate::dom::console::Console;
use crate::dom::document::Document;
use crate::dom::element::attributes::storage::AttrRef;
use crate::dom::element::{AttributeMutation, Element};
use crate::dom::iterators::ShadowIncluding;
use crate::dom::node::virtualmethods::VirtualMethods;
use crate::dom::node::{
    ChildrenMutation, CloneChildrenFlag, Node, NodeDamage, NodeTraits, UnbindContext,
};
use crate::dom::svg::svggraphicselement::SVGGraphicsElement;

/// Painting properties copied into the serialized SVG by
/// `SVGSVGElement::inline_computed_styles` (LumiWeb patch). `display` is
/// deliberately absent: Servo's UA sheet makes every SVG child
/// `display: none`, since layout only boxes the `<svg>` itself.
const INLINED_SVG_PROPERTIES: &[LonghandId] = &[
    LonghandId::Color,
    LonghandId::Fill,
    LonghandId::FillOpacity,
    LonghandId::FillRule,
    LonghandId::Stroke,
    LonghandId::StrokeWidth,
    LonghandId::StrokeOpacity,
    LonghandId::StrokeLinecap,
    LonghandId::StrokeLinejoin,
    LonghandId::StrokeDasharray,
    LonghandId::StrokeDashoffset,
    LonghandId::StrokeMiterlimit,
    LonghandId::StopColor,
    LonghandId::StopOpacity,
    LonghandId::ClipRule,
    LonghandId::Opacity,
    LonghandId::Visibility,
];

#[dom_struct]
pub(crate) struct SVGSVGElement {
    svggraphicselement: SVGGraphicsElement,
    #[no_trace]
    uuid: Uuid,
    viewbox_ratio: Cell<Option<f32>>,
    // The XML source of subtree rooted at this SVG element, serialized into
    // a base64 encoded `data:` url. This is cached to avoid recomputation
    // on each layout and must be invalidated when the subtree changes.
    #[no_trace]
    cached_serialized_data_url: AtomicRefCell<Option<Result<ServoUrl, ()>>>,
    // LumiWeb patch: this element's computed style when the cache above was
    // filled, to notice restyles (see `invalidate_if_restyled`).
    #[no_trace]
    #[ignore_malloc_size_of = "shared with the style system"]
    serialized_with_style: DomRefCell<Option<ServoArc<ComputedValues>>>,
}

impl SVGSVGElement {
    fn new_inherited(
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
    ) -> SVGSVGElement {
        SVGSVGElement {
            svggraphicselement: SVGGraphicsElement::new_inherited(local_name, prefix, document),
            uuid: Uuid::new_v4(),
            viewbox_ratio: Default::default(),
            cached_serialized_data_url: Default::default(),
            serialized_with_style: Default::default(),
        }
    }

    #[cfg_attr(crown, allow(crown::unrooted_must_root))]
    pub(crate) fn new(
        cx: &mut js::context::JSContext,
        local_name: LocalName,
        prefix: Option<Prefix>,
        document: &Document,
        proto: Option<HandleObject>,
    ) -> DomRoot<SVGSVGElement> {
        Node::reflect_weak_referenceable_node_with_proto(
            cx,
            Rc::new(SVGSVGElement::new_inherited(local_name, prefix, document)),
            document,
            proto,
        )
    }

    pub(crate) fn serialize_and_cache_subtree(&self, cx: &mut js::context::JSContext) {
        let document_fragment = self.owner_document().CreateDocumentFragment(cx);
        let cloned_node = Node::clone(
            cx,
            self.upcast(),
            None,
            CloneChildrenFlag::CloneChildren,
            None,
        );
        if document_fragment
            .upcast::<Node>()
            .AppendChild(cx, &cloned_node)
            .is_err()
        {
            error!("Unable to clone SVG tree");
            *self.cached_serialized_data_url.borrow_mut() = Some(Err(()));
            return;
        }

        // LumiWeb patch: see `inline_computed_styles`.
        self.inline_computed_styles(cx, &cloned_node);
        self.process_use_elements(cx, &cloned_node);
        // LumiWeb patch: see `strip_xmlns_attributes`.
        Self::strip_xmlns_attributes(cx, &cloned_node);

        let Ok(xml_source) = cloned_node.xml_serialize(TraversalScope::IncludeNode) else {
            *self.cached_serialized_data_url.borrow_mut() = Some(Err(()));
            return;
        };

        let xml_source: String = xml_source.into();
        let base64_encoded_source = base64::engine::general_purpose::STANDARD.encode(xml_source);
        let data_url = format!("data:image/svg+xml;base64,{base64_encoded_source}");
        match ServoUrl::parse(&data_url) {
            Ok(url) => *self.cached_serialized_data_url.borrow_mut() = Some(Ok(url)),
            Err(error) => error!("Unable to parse serialized SVG data url: {error}"),
        };

        // LumiWeb patch: watch for restyles (see `invalidate_if_restyled`).
        *self.serialized_with_style.borrow_mut() =
            self.upcast::<Element>().style_without_reflow();
        self.owner_window().watch_serialized_svg(self);
    }

    /// LumiWeb patch, called by the window after every reflow for each
    /// serialized `<svg>`. The serialization bakes in computed styles (see
    /// `inline_computed_styles`), so it goes stale when they change: a
    /// stylesheet that loads late, a class toggled on an ancestor, `:hover`.
    /// Only this element's own style is compared, which covers the usual case
    /// of icons inheriting `color`/`fill` from the page; a style change that
    /// only touches the inner shapes is not noticed.
    ///
    /// Returns whether the element still holds a serialization to watch.
    pub(crate) fn invalidate_if_restyled(&self, no_gc: &NoGC) -> bool {
        if self.cached_serialized_data_url.borrow().is_none() ||
            !self.upcast::<Node>().is_connected()
        {
            return false;
        }
        let current = self.upcast::<Element>().style_without_reflow();
        let changed = {
            let serialized = self.serialized_with_style.borrow();
            match (&*serialized, &current) {
                // Not restyled at all: stylo hands out the same `Arc`.
                (Some(old), Some(new)) if ServoArc::ptr_eq(old, new) => false,
                (Some(old), Some(new)) => INLINED_SVG_PROPERTIES.iter().any(|&property| {
                    let id = PropertyDeclarationId::Longhand(property);
                    old.computed_value_to_string(id) != new.computed_value_to_string(id)
                }),
                (None, None) => false,
                _ => true,
            }
        };
        if changed {
            self.invalidate_cached_serialized_subtree_and_rasterization_result(no_gc);
            return false;
        }
        // Keep the newest `Arc`, so the next check takes the fast path.
        *self.serialized_with_style.borrow_mut() = current;
        true
    }

    /// LumiWeb patch (see next/native/patches/README.md).
    ///
    /// The serialized subtree is rasterized as a standalone SVG document, so
    /// the page's stylesheets do not reach it: icons coloured through CSS
    /// (`fill` set by a class, `fill: currentColor`, ...) came out black or
    /// invisible. Here every element of the clone gets the computed values of
    /// the painting properties of its original as an inline `style`, which
    /// the rasterizer understands. Runs before `<use>` expansion, while the
    /// clone still mirrors the original node for node.
    fn inline_computed_styles(&self, cx: &mut JSContext, cloned_root: &Node) {
        let originals = self.upcast::<Node>().traverse_preorder(ShadowIncluding::No);
        let clones = cloned_root.traverse_preorder(ShadowIncluding::No);
        for (original, clone) in originals.zip(clones) {
            let (Some(original), Some(clone)) =
                (original.downcast::<Element>(), clone.downcast::<Element>())
            else {
                continue;
            };
            // Called right after a reflow, so the styles are current.
            let Some(style) = original.style_without_reflow() else {
                continue;
            };
            // The `<svg>` box's own opacity is already applied by layout.
            let is_root = original.upcast::<Node>() == self.upcast::<Node>();
            let mut css = String::new();
            for &property in INLINED_SVG_PROPERTIES {
                if is_root && property == LonghandId::Opacity {
                    continue;
                }
                let value =
                    style.computed_value_to_string(PropertyDeclarationId::Longhand(property));
                if !value.is_empty() {
                    css.push_str(property.name());
                    css.push(':');
                    css.push_str(&value);
                    css.push(';');
                }
            }
            clone.set_string_attribute(cx, &local_name!("style"), DOMString::from(css));
        }
    }

    /// LumiWeb patch (see next/native/patches/README.md).
    ///
    /// Markup such as `<svg xmlns="http://www.w3.org/2000/svg">` parsed as
    /// HTML (YouTube builds every icon this way) keeps `xmlns` as an
    /// attribute in the XMLNS namespace, and the XML serializer writes it next
    /// to the declaration it adds itself. The duplicate attribute makes the
    /// document malformed, so the icon silently failed to load. The
    /// serializer declares every namespace it uses, so these attributes can
    /// all go. (They are matched by namespace, not name: the HTML parser
    /// gives them an empty prefix, so their qualified name is `:xmlns`.)
    fn strip_xmlns_attributes(cx: &mut JSContext, root: &Node) {
        for node in root.traverse_preorder(ShadowIncluding::No) {
            let Some(element) = node.downcast::<Element>() else {
                continue;
            };
            let declarations: Vec<LocalName> = element
                .attrs()
                .borrow()
                .iter()
                .filter(|attr| attr.namespace() == &ns!(xmlns))
                .map(|attr| attr.local_name().clone())
                .collect();
            for name in declarations {
                element.remove_attribute(cx, &ns!(xmlns), &name);
            }
        }
    }

    fn process_use_elements(&self, cx: &mut JSContext, root_node: &Node) {
        for node in root_node.traverse_preorder(ShadowIncluding::No) {
            if let Some(element) = node.downcast::<Element>() &&
                element.local_name() == &local_name!("use")
            {
                self.process_single_use_element(cx, element, root_node)
            }
        }
    }

    fn process_single_use_element(
        &self,
        cx: &mut JSContext,
        use_element: &Element,
        root_node: &Node,
    ) {
        let href = use_element.get_string_attribute(&local_name!("href"));
        let Some(id_string) = href.str().strip_prefix("#").map(DOMString::from) else {
            return;
        };

        let document = self.upcast::<Node>().owner_doc();
        let Some(referenced_element) = document.GetElementById(cx, id_string) else {
            return;
        };
        let referenced_node = referenced_element.upcast::<Node>();

        // Don't use this node if it doesn't have an `<svg>` ancestor.
        if !referenced_node
            .inclusive_ancestors_unrooted(cx.no_gc(), ShadowIncluding::No)
            .any(|ancestor| ancestor.is::<SVGSVGElement>())
        {
            return;
        };

        // Don't use this node if it already exists within the same `<svg>` element.
        if referenced_node
            .inclusive_ancestors_unrooted(cx.no_gc(), ShadowIncluding::No)
            .any(|ancestor| *ancestor == self.upcast())
        {
            return;
        };

        let cloned_node = Node::clone(
            cx,
            referenced_node,
            None,
            CloneChildrenFlag::CloneChildren,
            None,
        );
        let _ = root_node.AppendChild(cx, &cloned_node);
    }

    fn invalidate_cached_serialized_subtree_and_rasterization_result(&self, no_gc: &NoGC) {
        let owner_window = self.owner_window();
        owner_window
            .image_cache()
            .evict_rasterized_image(&self.uuid);
        if let Some(Ok(url)) = &*self.cached_serialized_data_url.borrow() {
            owner_window.layout_mut().remove_cached_image(url);
            owner_window.image_cache().evict_completed_image(
                url,
                owner_window.origin().immutable(),
                &None,
            );
        }

        *self.cached_serialized_data_url.borrow_mut() = None;
        *self.serialized_with_style.borrow_mut() = None;
        self.upcast::<Node>().dirty(no_gc, NodeDamage::Other);
    }

    /// <https://www.w3.org/TR/SVG11/coords.html#ViewBoxAttribute>
    pub fn ratio_from_view_box(&self, view_box: Option<&DOMString>) -> Option<f32> {
        let view_box = view_box?;

        let view_box_str = view_box.str();
        let mut iter = view_box_str
            .split(|c| char_is_whitespace(c) || c == ',')
            .filter(|part| !part.is_empty());
        let _min_x = iter.next().and_then(|string| parse_double(string).ok())?;
        let _min_y = iter.next().and_then(|string| parse_double(string).ok())?;

        let width = iter.next().and_then(|string| parse_double(string).ok())?;
        if width == 0f64 {
            return None;
        }
        let height = iter.next().and_then(|string| parse_double(string).ok())?;
        if height == 0f64 {
            return None;
        }
        if width < 0f64 || height < 0f64 {
            Console::error_to_console(
                &self.global(),
                "ViewBox does not have valid dimension".into(),
            );
            return None;
        }

        if iter.next().is_none() {
            Some(width as f32 / height as f32)
        } else {
            None
        }
    }
}

impl<'dom> LayoutDom<'dom, SVGSVGElement> {
    pub(crate) fn data(self) -> SVGElementData<'dom> {
        let svg_id = self.unsafe_get().uuid;
        let element = self.upcast::<Element>();
        let width = element.get_attr_for_layout(&ns!(), &local_name!("width"));
        let height = element.get_attr_for_layout(&ns!(), &local_name!("height"));
        let view_box_ratio = self.unsafe_get().viewbox_ratio.get();
        SVGElementData {
            source: self
                .unsafe_get()
                .cached_serialized_data_url
                .borrow()
                .clone(),
            width,
            height,
            view_box_ratio,
            svg_id,
        }
    }
}

impl VirtualMethods for SVGSVGElement {
    fn super_type(&self) -> Option<&dyn VirtualMethods> {
        Some(self.upcast::<SVGGraphicsElement>() as &dyn VirtualMethods)
    }

    fn attribute_mutated(
        &self,
        cx: &mut js::context::JSContext,
        attr: AttrRef<'_>,
        mutation: AttributeMutation,
    ) {
        self.super_type()
            .unwrap()
            .attribute_mutated(cx, attr, mutation);

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }

    fn attribute_affects_presentational_hints(&self, attr: AttrRef<'_>) -> bool {
        match attr.local_name() {
            &local_name!("width") | &local_name!("height") => true,
            _ => self
                .super_type()
                .unwrap()
                .attribute_affects_presentational_hints(attr),
        }
    }

    fn parse_plain_attribute(&self, name: &LocalName, value: DOMString) -> AttrValue {
        match *name {
            local_name!("width") | local_name!("height") => {
                let value = &value.str();
                let parser = &mut Parser::new(value);
                let doc = self.owner_document();
                let url = doc.url().into_url().into();
                let context = ParserContext::new(
                    Origin::Author,
                    &url,
                    None,
                    ParsingMode::ALLOW_UNITLESS_LENGTH,
                    doc.quirks_mode(),
                    /* namespaces = */ Default::default(),
                    None,
                    None,
                    /* attr_taint = */ Default::default(),
                );
                let val = LengthPercentage::parse_quirky(
                    &context,
                    parser,
                    style::values::specified::AllowQuirks::Always,
                );
                AttrValue::LengthPercentage(value.to_string(), val.ok())
            },

            local_name!("viewBox") => {
                let viewbox_ratio = self.ratio_from_view_box(Some(&value));
                self.viewbox_ratio.set(viewbox_ratio);
                self.super_type()
                    .unwrap()
                    .parse_plain_attribute(name, value)
            },
            _ => self
                .super_type()
                .unwrap()
                .parse_plain_attribute(name, value),
        }
    }

    fn children_changed(&self, cx: &mut JSContext, mutation: &ChildrenMutation) {
        if let Some(super_type) = self.super_type() {
            super_type.children_changed(cx, mutation);
        }

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }

    fn unbind_from_tree(&self, cx: &mut js::context::JSContext, context: &UnbindContext<'_>) {
        if let Some(s) = self.super_type() {
            s.unbind_from_tree(cx, context);
        }

        self.invalidate_cached_serialized_subtree_and_rasterization_result(cx.no_gc());
    }
}
